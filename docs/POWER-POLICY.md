# Powerd system policy

Powerd is the single policy authority for OS-layer power management. Kernel and platform services are mechanism providers: they apply requested transitions and report observed state. They must not maintain competing system-wide policy.

## Policy model

The powerd::policy module is a deterministic, no-I/O resolver. Its configuration is PolicyConfig; inputs are PolicyInput; output is PolicyDecision. Temperatures are integer millidegrees Celsius and durations are milliseconds.

| Setting | Default |
|---|---:|
| AC mode | Balanced |
| Battery mode | PowerSaver |
| Low battery threshold | 20% |
| Critical battery threshold | 8% |
| Warm / hot / critical temperature | 80 / 90 / 100 °C |
| Display idle timeout | 60 s |
| Runtime device power management | enabled |

## Resolution and precedence

1. Thermal critical and critical-battery conditions override user/admin performance requests.
2. Hot thermal state forces PowerSaver and a 45% CPU performance cap.
3. Warm thermal state caps requested CPU performance at 70%.
4. Low battery prevents a Performance request from remaining in Performance mode.
5. Otherwise an explicit requested mode wins; absent that, AC or battery default applies.

Thermal outputs are provider requests, not claims that hardware has already changed. A provider must report actual CPU, fan, device and display state. Missing telemetry is treated as unknown, never as a fabricated safe reading.

## Safety semantics

- Critical battery sets request_low_battery_sleep; the system coordinator must route that request through the normal forced-sleep path.
- Critical temperature sets thermal_shutdown_required; a platform safety provider must perform the ordered emergency shutdown.
- Fan policy is descriptive until a real fan-control provider exists.
- display_idle_ms and runtime_device_pm are policy targets; they do not imply that display or device providers are already integrated.
- Configuration must pass PolicyConfig::validate before activation.

## Integration contract

Powerd resolves policy and owns arbitration. CPU, device, display, ACPI/EC, fan and sleep providers execute actions and return success/failure plus observed state. The daemon should publish requested and actual values separately, retain transition history, and degrade safely when a provider is absent. PowerCore now owns the active policy configuration, telemetry snapshot and resolved decision. Power-source changes and telemetry/configuration updates recompute policy and emit Action::PolicyUpdated when the effective decision changes. The userland daemon consumes and logs that action. This is the provider notification seam; CPU, device, fan, display and emergency-sleep mechanisms still need concrete provider implementations and actual-state acknowledgements.


## Provider API (implemented contract; no hardware backend implied)

`powerd::platform::PowerPolicyProvider` is the mechanism boundary. The coordinator supplies a monotonically increasing generation and the resolved `PolicyDecision`. The provider returns a `PolicyApplyReport` containing that generation and optional observed values for CPU cap, runtime device PM, display timeout, fan policy and emergency-shutdown arming.

- `None` means unsupported or unobservable; it is not success.
- A mismatched generation is rejected as `VerificationFailed`, preventing a stale acknowledgement from being presented as the current result.
- `Unsupported`, `Busy`, `InvalidRequest`, `HardwareFailure` and `VerificationFailed` remain explicit errors for the coordinator to log and expose.
- The contract deliberately does not put hardware access in powerd. A kernel or platform service implements the provider using its existing device and firmware interfaces.

The provider contract and host unit tests are in place. The current AuroraOS userland daemon does not yet instantiate a `PowerPolicyProvider`, publish observed reports, or wire low-battery sleep and thermal emergency requests into their platform actions. Those remain integration work, not completed features.

## Current daemon status and migration boundary

The daemon status now prints the resolved **requested** profile (source, mode, thermal state, CPU cap, runtime-PM target, display timeout and fan policy) separately from the provider line. Until a provider is connected, applied state is explicitly unknown. The low-battery sleep and thermal-shutdown fields are requests only; this display does not claim that either safety action has run.

The current kernel-to-powerd ABI (\`abi/poweripc.rs\`) reports AC-versus-battery source but carries no battery percentage, temperature samples, provider capabilities, policy generations or provider acknowledgements. Consequently the daemon cannot yet resolve telemetry-driven policy or truthfully publish mechanism state. Adding those fields requires a versioned ABI extension and a bounded, authenticated provider message path; it must not be inferred from acpid's human-readable status output.

There is also a legacy ownership conflict to migrate: \`acpid\` currently computes passive thermal throttling and asks the kernel to apply it, while powerd's policy resolver independently defines thermal caps. Until a versioned telemetry/action bridge replaces that path, the legacy acpid thermal behavior remains active and is not represented as powerd-applied state. The migration must first feed structured thermal samples to powerd, then have powerd issue a generation-tagged cap request through a kernel mechanism provider, verify the applied cap, and only then retire the duplicate acpid policy. Critical shutdown must likewise be an acknowledged, ordered platform operation, not a daemon log message or an unverified boolean.

The next integration milestones are therefore: (1) structured telemetry and provider capability discovery; (2) generation-tagged apply/acknowledgement and observed-state reporting; (3) low-battery sleep routed through the forced-sleep coordinator; (4) thermal emergency shutdown through an ordered and acknowledged platform path; (5) device identity/parent topology and runtime-PM lifecycle integration; and (6) migration of legacy acpid thermal policy without a gap in protection.
