//! System-wide power policy model and deterministic policy resolver.
//!
//! This module owns decisions, not hardware operations. Providers apply the
//! returned profile and report the actual state through the platform boundary.
use crate::types::PowerSource;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerMode { Performance, Balanced, PowerSaver }
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ThermalState { Normal, Warm, Hot, Critical }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FanPolicy { Firmware, Quiet, Aggressive, Emergency }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PolicyConfig {
    pub ac_mode: PowerMode,
    pub battery_mode: PowerMode,
    pub low_battery_percent: u8,
    pub critical_battery_percent: u8,
    pub warm_millicelsius: i32,
    pub hot_millicelsius: i32,
    pub critical_millicelsius: i32,
    pub display_idle_ms: u64,
    pub runtime_device_pm: bool,
}
impl Default for PolicyConfig {
    fn default() -> Self {
        Self { ac_mode: PowerMode::Balanced, battery_mode: PowerMode::PowerSaver,
            low_battery_percent: 20, critical_battery_percent: 8,
            warm_millicelsius: 80_000, hot_millicelsius: 90_000,
            critical_millicelsius: 100_000, display_idle_ms: 60_000,
            runtime_device_pm: true }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigError { BatteryThresholdOutOfRange, BatteryThresholdOrder, ThermalThresholdOrder, ZeroDisplayTimeout }
impl PolicyConfig {
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.low_battery_percent > 100 || self.critical_battery_percent > 100 { return Err(ConfigError::BatteryThresholdOutOfRange); }
        if self.critical_battery_percent >= self.low_battery_percent { return Err(ConfigError::BatteryThresholdOrder); }
        if self.warm_millicelsius >= self.hot_millicelsius || self.hot_millicelsius >= self.critical_millicelsius { return Err(ConfigError::ThermalThresholdOrder); }
        if self.display_idle_ms == 0 { return Err(ConfigError::ZeroDisplayTimeout); }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PolicyInput {
    pub source: PowerSource,
    pub battery_percent: Option<u8>,
    pub temperature_millicelsius: Option<i32>,
    /// Optional user/admin mode; safety limits always take precedence.
    pub requested_mode: Option<PowerMode>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PolicyDecision {
    pub mode: PowerMode,
    pub thermal: ThermalState,
    /// Maximum requested CPU performance; the provider must enforce it.
    pub cpu_performance_cap: u8,
    pub runtime_device_pm: bool,
    pub display_idle_ms: u64,
    pub fan: FanPolicy,
    pub request_low_battery_sleep: bool,
    pub thermal_shutdown_required: bool,
}

pub fn resolve(cfg: &PolicyConfig, input: PolicyInput) -> PolicyDecision {
    let thermal = match input.temperature_millicelsius {
        Some(t) if t >= cfg.critical_millicelsius => ThermalState::Critical,
        Some(t) if t >= cfg.hot_millicelsius => ThermalState::Hot,
        Some(t) if t >= cfg.warm_millicelsius => ThermalState::Warm,
        _ => ThermalState::Normal,
    };
    let battery_critical = input.source == PowerSource::Battery && input.battery_percent.map_or(false, |p| p <= cfg.critical_battery_percent);
    let battery_low = input.source == PowerSource::Battery && input.battery_percent.map_or(false, |p| p <= cfg.low_battery_percent);
    let mut mode = input.requested_mode.unwrap_or(match input.source { PowerSource::Ac => cfg.ac_mode, PowerSource::Battery => cfg.battery_mode });
    if battery_low && mode == PowerMode::Performance { mode = PowerMode::Balanced; }
    if battery_critical || thermal >= ThermalState::Hot { mode = PowerMode::PowerSaver; }
    let (cpu_performance_cap, fan) = match thermal {
        ThermalState::Normal => (match mode { PowerMode::Performance => 100, PowerMode::Balanced => 85, PowerMode::PowerSaver => 60 }, FanPolicy::Firmware),
        ThermalState::Warm => (70, FanPolicy::Quiet),
        ThermalState::Hot => (45, FanPolicy::Aggressive),
        ThermalState::Critical => (25, FanPolicy::Emergency),
    };
    PolicyDecision { mode, thermal, cpu_performance_cap, runtime_device_pm: cfg.runtime_device_pm,
        display_idle_ms: cfg.display_idle_ms, fan, request_low_battery_sleep: battery_critical,
        thermal_shutdown_required: thermal == ThermalState::Critical }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn source_selects_default_profile() {
        let c = PolicyConfig::default();
        let ac = resolve(&c, PolicyInput { source: PowerSource::Ac, battery_percent: None, temperature_millicelsius: None, requested_mode: None });
        let bat = resolve(&c, PolicyInput { source: PowerSource::Battery, battery_percent: Some(70), temperature_millicelsius: None, requested_mode: None });
        assert_eq!(ac.mode, PowerMode::Balanced); assert_eq!(bat.mode, PowerMode::PowerSaver);
    }
    #[test] fn safety_overrides_requested_performance() {
        let c = PolicyConfig::default();
        let d = resolve(&c, PolicyInput { source: PowerSource::Battery, battery_percent: Some(5), temperature_millicelsius: Some(92_000), requested_mode: Some(PowerMode::Performance) });
        assert_eq!(d.mode, PowerMode::PowerSaver); assert_eq!(d.thermal, ThermalState::Hot);
        assert_eq!(d.cpu_performance_cap, 45); assert!(d.request_low_battery_sleep);
    }
    #[test] fn critical_temperature_requests_shutdown() {
        let c = PolicyConfig::default();
        let d = resolve(&c, PolicyInput { source: PowerSource::Ac, battery_percent: None, temperature_millicelsius: Some(100_000), requested_mode: None });
        assert!(d.thermal_shutdown_required); assert_eq!(d.fan, FanPolicy::Emergency);
    }
    #[test] fn invalid_threshold_order_is_rejected() {
        let mut c = PolicyConfig::default(); c.critical_battery_percent = c.low_battery_percent;
        assert_eq!(c.validate(), Err(ConfigError::BatteryThresholdOrder));
    }
}
