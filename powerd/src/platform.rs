//! Boundary to the outside world. The core never calls this; the daemon's
//! run loop does, translating between platform events and the core.
//!
//! Power policy has a separate provider contract: powerd remains the policy
//! authority, while providers own the hardware-specific mechanisms and must
//! report observed state rather than treating a request as proof of success.
use crate::graph::PowerGraph;
use crate::policy::PolicyDecision;
use crate::types::*;
use alloc::vec::Vec;

pub trait PowerPlatform {
    /// Block until the next platform event.
    fn next_event(&mut self) -> Option<PowerEvent>;
    fn allow(&mut self, token: AckToken);
    fn deny(&mut self, token: AckToken);
    fn request_sleep(&mut self, reason: SleepReason);
    fn set_platform_assertion(&mut self, kind: AssertKind, on: bool);
    /// Current power-domain tree, rebuilt on demand.
    fn snapshot_graph(&mut self) -> PowerGraph;
}

/// Hardware mechanisms that implement the system-wide policy selected by
/// powerd. Implementations may support only a subset of mechanisms.
pub trait PowerPolicyProvider {
    /// Apply the supplied policy generation. The report must describe observed
    /// state after the attempt; unsupported or failed mechanisms stay unknown.
    fn apply_policy(
        &mut self,
        generation: u64,
        requested: PolicyDecision,
    ) -> Result<PolicyApplyReport, ProviderError>;
}

/// A provider's observed state. None means unsupported or not observable;
/// it must never be interpreted as successfully applied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PolicyApplyReport {
    pub generation: u64,
    pub cpu_performance_cap: Option<u8>,
    pub runtime_device_pm: Option<bool>,
    pub display_idle_ms: Option<u64>,
    pub fan: Option<crate::policy::FanPolicy>,
    pub thermal_shutdown_armed: Option<bool>,
}

/// Failure to apply or verify a requested policy. Providers should use
/// Unsupported when a mechanism is absent and VerificationFailed when the
/// operation completed but the resulting state could not be confirmed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderError {
    Unsupported,
    Busy,
    InvalidRequest,
    HardwareFailure,
    VerificationFailed,
}

/// Carry out the core's actions that concern the platform. Client
/// notifications and logging are returned for the IPC layer to handle.
pub fn apply<P: PowerPlatform>(p: &mut P, actions: Vec<Action>) -> Vec<Action> {
    let mut rest = Vec::new();
    for a in actions {
        match a {
            Action::Allow(t) => p.allow(t),
            Action::Deny(t) => p.deny(t),
            Action::RequestSleep(r) => p.request_sleep(r),
            Action::SetPlatformAssertion { kind, on } => p.set_platform_assertion(kind, on),
            other => rest.push(other),
        }
    }
    rest
}

/// Invoke a policy provider without conflating requested and observed state.
/// The caller owns generation sequencing and must retain/report errors.
pub fn apply_policy<P: PowerPolicyProvider>(
    provider: &mut P,
    generation: u64,
    requested: PolicyDecision,
) -> Result<PolicyApplyReport, ProviderError> {
    let report = provider.apply_policy(generation, requested)?;
    if report.generation != generation {
        return Err(ProviderError::VerificationFailed);
    }
    Ok(report)
}

#[cfg(test)]
mod policy_provider_tests {
    use super::*;
    use crate::policy::{FanPolicy, PowerMode, ThermalState};

    struct MockProvider {
        report: PolicyApplyReport,
    }
    impl PowerPolicyProvider for MockProvider {
        fn apply_policy(&mut self, generation: u64, _: PolicyDecision) -> Result<PolicyApplyReport, ProviderError> {
            self.report.generation = generation;
            Ok(self.report)
        }
    }

    fn decision() -> PolicyDecision {
        PolicyDecision {
            mode: PowerMode::Balanced,
            thermal: ThermalState::Normal,
            cpu_performance_cap: 85,
            runtime_device_pm: true,
            display_idle_ms: 60_000,
            fan: FanPolicy::Firmware,
            request_low_battery_sleep: false,
            thermal_shutdown_required: false,
            battery_warning: false,
            display_held: false,
        }
    }

    #[test]
    fn provider_report_is_separate_from_requested_policy() {
        let mut provider = MockProvider {
            report: PolicyApplyReport { cpu_performance_cap: Some(80), ..PolicyApplyReport::default() },
        };
        let observed = apply_policy(&mut provider, 7, decision()).unwrap();
        assert_eq!(observed.generation, 7);
        assert_eq!(observed.cpu_performance_cap, Some(80));
        assert_eq!(observed.runtime_device_pm, None);
    }

    #[test]
    fn stale_provider_report_is_rejected() {
        struct Stale;
        impl PowerPolicyProvider for Stale {
            fn apply_policy(&mut self, _: u64, _: PolicyDecision) -> Result<PolicyApplyReport, ProviderError> {
                Ok(PolicyApplyReport { generation: 1, ..PolicyApplyReport::default() })
            }
        }
        assert_eq!(apply_policy(&mut Stale, 2, decision()), Err(ProviderError::VerificationFailed));
    }

    #[test]
    fn provider_errors_are_preserved() {
        struct Missing;
        impl PowerPolicyProvider for Missing {
            fn apply_policy(&mut self, _: u64, _: PolicyDecision) -> Result<PolicyApplyReport, ProviderError> {
                Err(ProviderError::Unsupported)
            }
        }
        assert_eq!(apply_policy(&mut Missing, 1, decision()), Err(ProviderError::Unsupported));
    }
}

/// How the machine woke, as powerd judges it: the kernel reports what woke it (`source`, `WAKE_SRC_*`); an RTC
/// alarm powerd set for maintenance (`maintenance_alarm`: an idle or lid sleep with `idlewake`) is a dark wake,
/// which goes back to sleep unless someone uses the machine. A scheduled wake, a button or input is a full wake.
pub fn wake_kind(reported: u64, source: u64, maintenance_alarm: bool) -> crate::types::WakeKind {
    use crate::wire;
    if reported == wire::WAKE_DARK || (source == wire::WAKE_SRC_RTC && maintenance_alarm) { crate::types::WakeKind::Dark } else { crate::types::WakeKind::Full }
}

#[cfg(test)]
mod wake_tests {
    use super::wake_kind;
    use crate::types::WakeKind;
    use crate::wire;
    #[test]
    fn only_maintenance_alarms_wake_dark() {
        assert_eq!(wake_kind(wire::WAKE_FULL, wire::WAKE_SRC_RTC, true), WakeKind::Dark);
        assert_eq!(wake_kind(wire::WAKE_FULL, wire::WAKE_SRC_RTC, false), WakeKind::Full);
        assert_eq!(wake_kind(wire::WAKE_FULL, wire::WAKE_SRC_INPUT, true), WakeKind::Full);
        assert_eq!(wake_kind(wire::WAKE_FULL, wire::WAKE_SRC_BUTTON, true), WakeKind::Full);
        assert_eq!(wake_kind(wire::WAKE_DARK, wire::WAKE_SRC_UNKNOWN, false), WakeKind::Dark);
    }
}
