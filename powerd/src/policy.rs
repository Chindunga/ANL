//! System-wide power policy model and deterministic policy resolver.
//!
//! This module owns decisions, not hardware operations. Providers apply the
//! returned profile and report the actual state through the platform boundary
//! (`provider` module); a request is never taken as proof of success.
//!
//! CPU performance cap: the most CPU time ordinary applications may use, in
//! percent (100: no limit). System servers, real-time tasks and the kernel are
//! never limited. A provider enforces it with whatever mechanism it has (on
//! AuroraOS today: withholding scheduler ticks from applications, in steps of
//! 12.5%) and reports the value it actually applied.
use crate::types::PowerSource;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerMode { Performance, Balanced, PowerSaver }
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ThermalState { Normal, Warm, Hot, Critical }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FanPolicy { Firmware, Quiet, Aggressive, Emergency }

impl PowerMode {
    pub fn name(self) -> &'static str { match self { PowerMode::Performance => "performance", PowerMode::Balanced => "balanced", PowerMode::PowerSaver => "power-saver" } }
    pub fn from_setting(v: u64) -> Option<PowerMode> { match v { 0 => Some(PowerMode::Performance), 1 => Some(PowerMode::Balanced), 2 => Some(PowerMode::PowerSaver), _ => None } }
    /// CPU cap of the mode at a normal temperature.
    pub fn cap(self) -> u8 { match self { PowerMode::Performance | PowerMode::Balanced => 100, PowerMode::PowerSaver => 75 } }
}
impl ThermalState {
    pub fn name(self) -> &'static str { match self { ThermalState::Normal => "normal", ThermalState::Warm => "warm", ThermalState::Hot => "hot", ThermalState::Critical => "critical" } }
}
impl FanPolicy {
    pub fn name(self) -> &'static str { match self { FanPolicy::Firmware => "firmware", FanPolicy::Quiet => "quiet", FanPolicy::Aggressive => "aggressive", FanPolicy::Emergency => "emergency" } }
    pub fn code(self) -> u8 { match self { FanPolicy::Firmware => 0, FanPolicy::Quiet => 1, FanPolicy::Aggressive => 2, FanPolicy::Emergency => 3 } }
}

/// A thermal state is only left once the temperature is this far below the line that entered it.
pub const HYSTERESIS_MC: i32 = 3_000;
/// With a firmware passive point, "warm" starts this far below it.
pub const WARM_BELOW_PASSIVE_MC: i32 = 5_000;
/// With a passive point but no critical point, the hot range is taken to span this much.
pub const DEFAULT_HOT_SPAN_MC: i32 = 15_000;
/// CPU caps: warm, the top and the bottom of the hot range, and critical.
pub const WARM_CAP: u8 = 88;
pub const HOT_CAP_TOP: u8 = 75;
pub const HOT_CAP_BOTTOM: u8 = 50;
pub const CRITICAL_CAP: u8 = 25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PolicyConfig {
    pub ac_mode: PowerMode,
    pub battery_mode: PowerMode,
    pub low_battery_percent: u8,
    pub critical_battery_percent: u8,
    /// Used when the firmware gives a zone no trip points.
    pub warm_millicelsius: i32,
    pub hot_millicelsius: i32,
    pub critical_millicelsius: i32,
    /// 0: never blank the display.
    pub display_idle_ms: u64,
    pub runtime_device_pm: bool,
}
impl Default for PolicyConfig {
    fn default() -> Self {
        Self { ac_mode: PowerMode::Balanced, battery_mode: PowerMode::PowerSaver,
            low_battery_percent: 20, critical_battery_percent: 8,
            warm_millicelsius: 80_000, hot_millicelsius: 90_000,
            critical_millicelsius: 100_000, display_idle_ms: 600_000,
            runtime_device_pm: true }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigError { BatteryThresholdOutOfRange, BatteryThresholdOrder, ThermalThresholdOrder, DisplayTimeoutTooLong }
impl PolicyConfig {
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.low_battery_percent > 100 || self.critical_battery_percent > 100 { return Err(ConfigError::BatteryThresholdOutOfRange); }
        if self.critical_battery_percent >= self.low_battery_percent { return Err(ConfigError::BatteryThresholdOrder); }
        if self.warm_millicelsius >= self.hot_millicelsius || self.hot_millicelsius >= self.critical_millicelsius { return Err(ConfigError::ThermalThresholdOrder); }
        if self.display_idle_ms > 86_400_000 { return Err(ConfigError::DisplayTimeoutTooLong); }
        Ok(())
    }
}

/// What the resolver is told. Every reading is optional: `None` means unknown or stale, and no action
/// is taken on it (a missing battery reading never triggers a low-battery sleep).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PolicyInput {
    pub source: PowerSource,
    pub battery_percent: Option<u8>,
    /// The hottest zone (closest to, or furthest past, its hot line).
    pub temperature_millicelsius: Option<i32>,
    /// Optional user/admin mode; safety limits always take precedence.
    pub requested_mode: Option<PowerMode>,
    /// That zone's firmware trip points (`_PSV`, `_CRT`), when given.
    pub passive_millicelsius: Option<i32>,
    pub critical_trip_millicelsius: Option<i32>,
    /// The battery's own critical flag (`_BST`).
    pub battery_critical_flag: bool,
    /// The battery is charging or full (no low-battery action).
    pub battery_charging: bool,
    /// A `PreventDisplaySleep` assertion is held.
    pub display_held: bool,
    /// The previous thermal state, for hysteresis.
    pub previous_thermal: ThermalState,
}
impl PolicyInput {
    pub fn new(source: PowerSource) -> Self {
        Self { source, battery_percent: None, temperature_millicelsius: None, requested_mode: None, passive_millicelsius: None,
            critical_trip_millicelsius: None, battery_critical_flag: false, battery_charging: false, display_held: false, previous_thermal: ThermalState::Normal }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PolicyDecision {
    pub mode: PowerMode,
    pub thermal: ThermalState,
    /// Maximum requested CPU performance; the provider must enforce it.
    pub cpu_performance_cap: u8,
    pub runtime_device_pm: bool,
    /// 0: never blank (configured so, or held off by an assertion).
    pub display_idle_ms: u64,
    pub fan: FanPolicy,
    pub request_low_battery_sleep: bool,
    pub thermal_shutdown_required: bool,
    /// The battery is at or below the warning level (and not charging).
    pub battery_warning: bool,
    /// The display timeout is held off by a `PreventDisplaySleep` assertion.
    pub display_held: bool,
}

/// The temperature lines in use: warm, hot, critical (milli-degrees Celsius), from the firmware's trip points
/// when it gives a passive point, else from the configuration.
pub fn thresholds(cfg: &PolicyConfig, passive: Option<i32>, critical: Option<i32>) -> (i32, i32, i32) {
    match passive {
        Some(p) => {
            let c = critical.filter(|&c| c > p).unwrap_or(p + DEFAULT_HOT_SPAN_MC);
            (p - WARM_BELOW_PASSIVE_MC, p, c)
        }
        None => {
            let c = critical.filter(|&c| c > cfg.hot_millicelsius).unwrap_or(cfg.critical_millicelsius);
            (cfg.warm_millicelsius, cfg.hot_millicelsius, c)
        }
    }
}

fn thermal_state(t: Option<i32>, lines: (i32, i32, i32), prev: ThermalState) -> ThermalState {
    let Some(t) = t else { return ThermalState::Normal };
    let (w, h, c) = lines;
    let raw = if t >= c { ThermalState::Critical } else if t >= h { ThermalState::Hot } else if t >= w { ThermalState::Warm } else { ThermalState::Normal };
    if raw >= prev || prev == ThermalState::Critical { return raw; }
    // Coming down: stay in the previous state until the temperature is HYSTERESIS below its line.
    let line = match prev { ThermalState::Hot => h, ThermalState::Warm => w, _ => return raw };
    if t > line - HYSTERESIS_MC { prev } else { raw }
}

pub fn resolve(cfg: &PolicyConfig, input: PolicyInput) -> PolicyDecision {
    let lines = thresholds(cfg, input.passive_millicelsius, input.critical_trip_millicelsius);
    let thermal = thermal_state(input.temperature_millicelsius, lines, input.previous_thermal);
    let discharging = input.source == PowerSource::Battery && !input.battery_charging;
    let known = input.battery_percent;
    let battery_critical = discharging && known.is_some() && (known.map_or(false, |p| p <= cfg.critical_battery_percent) || input.battery_critical_flag);
    let battery_low = discharging && known.map_or(false, |p| p <= cfg.low_battery_percent);
    let mut mode = input.requested_mode.unwrap_or(match input.source { PowerSource::Ac => cfg.ac_mode, PowerSource::Battery => cfg.battery_mode });
    if battery_low && mode == PowerMode::Performance { mode = PowerMode::Balanced; }
    if battery_critical || thermal >= ThermalState::Hot { mode = PowerMode::PowerSaver; }
    let (thermal_cap, fan) = match thermal {
        ThermalState::Normal => (100, FanPolicy::Firmware),
        ThermalState::Warm => (WARM_CAP, FanPolicy::Quiet),
        ThermalState::Hot => {
            // From HOT_CAP_TOP at the hot line down to HOT_CAP_BOTTOM at the critical line.
            let (_, h, c) = lines;
            let t = input.temperature_millicelsius.unwrap_or(h).clamp(h, c);
            let span = (c - h).max(1) as i64;
            let drop = ((HOT_CAP_TOP - HOT_CAP_BOTTOM) as i64 * (t - h) as i64 / span) as u8;
            (HOT_CAP_TOP - drop, FanPolicy::Aggressive)
        }
        ThermalState::Critical => (CRITICAL_CAP, FanPolicy::Emergency),
    };
    let display_idle_ms = if input.display_held { 0 } else { cfg.display_idle_ms };
    PolicyDecision { mode, thermal, cpu_performance_cap: mode.cap().min(thermal_cap), runtime_device_pm: cfg.runtime_device_pm,
        display_idle_ms, fan, request_low_battery_sleep: battery_critical,
        thermal_shutdown_required: thermal == ThermalState::Critical, battery_warning: battery_low, display_held: input.display_held }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn inp(source: PowerSource) -> PolicyInput { PolicyInput::new(source) }
    #[test] fn source_selects_default_profile() {
        let c = PolicyConfig::default();
        let ac = resolve(&c, inp(PowerSource::Ac));
        let bat = resolve(&c, PolicyInput { battery_percent: Some(70), ..inp(PowerSource::Battery) });
        assert_eq!(ac.mode, PowerMode::Balanced); assert_eq!(bat.mode, PowerMode::PowerSaver);
        assert_eq!(ac.cpu_performance_cap, 100); assert_eq!(bat.cpu_performance_cap, 75);
    }
    #[test] fn safety_overrides_requested_performance() {
        let c = PolicyConfig::default();
        let d = resolve(&c, PolicyInput { battery_percent: Some(5), temperature_millicelsius: Some(92_000), requested_mode: Some(PowerMode::Performance), ..inp(PowerSource::Battery) });
        assert_eq!(d.mode, PowerMode::PowerSaver); assert_eq!(d.thermal, ThermalState::Hot);
        // 2 C into a 10 C hot range: 75 - 25 * 2/10.
        assert_eq!(d.cpu_performance_cap, 70); assert!(d.request_low_battery_sleep); assert!(d.battery_warning);
    }
    #[test] fn firmware_trip_points_set_the_lines() {
        // The test machine's TZ01: 92.5 C, passive 85 C, critical 100 C. Halfway through the hot range.
        let c = PolicyConfig::default();
        let d = resolve(&c, PolicyInput { temperature_millicelsius: Some(92_500), passive_millicelsius: Some(85_000), critical_trip_millicelsius: Some(100_000), ..inp(PowerSource::Ac) });
        assert_eq!(d.thermal, ThermalState::Hot);
        assert_eq!(d.cpu_performance_cap, 63);
        assert_eq!(thresholds(&c, Some(85_000), None), (80_000, 85_000, 100_000));
    }
    #[test] fn critical_temperature_requests_shutdown() {
        let c = PolicyConfig::default();
        let d = resolve(&c, PolicyInput { temperature_millicelsius: Some(100_000), ..inp(PowerSource::Ac) });
        assert!(d.thermal_shutdown_required); assert_eq!(d.fan, FanPolicy::Emergency); assert_eq!(d.cpu_performance_cap, CRITICAL_CAP);
    }
    #[test] fn hysteresis_holds_a_state_near_its_line() {
        let c = PolicyConfig::default();
        let at = |t: i32, prev| resolve(&c, PolicyInput { temperature_millicelsius: Some(t), previous_thermal: prev, ..inp(PowerSource::Ac) }).thermal;
        assert_eq!(at(89_000, ThermalState::Normal), ThermalState::Warm);
        assert_eq!(at(89_000, ThermalState::Hot), ThermalState::Hot);
        assert_eq!(at(86_900, ThermalState::Hot), ThermalState::Warm);
        assert_eq!(at(78_000, ThermalState::Warm), ThermalState::Warm);
        assert_eq!(at(76_000, ThermalState::Warm), ThermalState::Normal);
    }
    #[test] fn unknown_battery_never_triggers_actions() {
        let c = PolicyConfig::default();
        let d = resolve(&c, PolicyInput { battery_critical_flag: true, ..inp(PowerSource::Battery) });
        assert!(!d.request_low_battery_sleep && !d.battery_warning);
        let d = resolve(&c, PolicyInput { battery_percent: Some(3), battery_charging: true, ..inp(PowerSource::Battery) });
        assert!(!d.request_low_battery_sleep && !d.battery_warning);
        let d = resolve(&c, PolicyInput { battery_percent: Some(50), battery_critical_flag: true, ..inp(PowerSource::Battery) });
        assert!(d.request_low_battery_sleep);
    }
    #[test] fn display_assertion_holds_off_blanking() {
        let c = PolicyConfig::default();
        assert_eq!(resolve(&c, inp(PowerSource::Ac)).display_idle_ms, 600_000);
        let d = resolve(&c, PolicyInput { display_held: true, ..inp(PowerSource::Ac) });
        assert_eq!(d.display_idle_ms, 0); assert!(d.display_held);
    }
    #[test] fn invalid_threshold_order_is_rejected() {
        let mut c = PolicyConfig::default(); c.critical_battery_percent = c.low_battery_percent;
        assert_eq!(c.validate(), Err(ConfigError::BatteryThresholdOrder));
        let mut c = PolicyConfig::default(); c.hot_millicelsius = c.critical_millicelsius;
        assert_eq!(c.validate(), Err(ConfigError::ThermalThresholdOrder));
    }
    #[test] fn every_mode_and_thermal_state_resolves() {
        let c = PolicyConfig::default();
        for m in [PowerMode::Performance, PowerMode::Balanced, PowerMode::PowerSaver] {
            for t in [None, Some(50_000), Some(82_000), Some(95_000), Some(120_000)] {
                for s in [PowerSource::Ac, PowerSource::Battery] {
                    let d = resolve(&c, PolicyInput { temperature_millicelsius: t, requested_mode: Some(m), battery_percent: Some(60), ..inp(s) });
                    assert!(d.cpu_performance_cap <= 100 && d.cpu_performance_cap >= CRITICAL_CAP);
                    assert!(d.cpu_performance_cap <= m.cap());
                }
            }
        }
    }
}
