//! Thermal and battery emergencies: what happens, in what order, and what happens when a step fails.
//!
//! Thermal (a zone at its critical point):
//!   1. at once: the emergency policy generation (CPU cap 25%, fans to emergency where a provider can,
//!      the kernel's shutdown safety net armed) and a notice to the person;
//!   2. after [`THERMAL_GRACE_MS`] (time to save nothing heavy, and for the providers to acknowledge):
//!      an ordered power-off request;
//!   3. the kernel powers off by itself `wire::EMERGENCY_DEADLINE_MS` after the critical reading if no
//!      request came (this daemon dead or stuck), so a failure here cannot leave a hot machine running.
//! If the zone cools below critical before step 2, the emergency is called off and logged.
//!
//! Battery (at or below the critical level, or flagged critical by the firmware, while discharging):
//!   1. a warning at the low level, once per crossing;
//!   2. at the critical level: a sleep request (low battery cannot be held off by an assertion);
//!   3. if the machine is still awake and still critical [`BATTERY_SLEEP_WAIT_MS`] later (the sleep was not
//!      possible, or it woke up again), or the sleep could not happen at all: an ordered power-off.
//! Missing or stale battery readings start nothing and call nothing off.
use crate::policy::PolicyDecision;
use crate::wire;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub const THERMAL_GRACE_MS: u64 = 5_000;
pub const BATTERY_SLEEP_WAIT_MS: u64 = 120_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// A notice: `wire::NOTE_*` code, its number, the subject. [`Step::text`] gives the sentence.
    Note { code: u64, arg: u64, subject: String },
    Sleep(String),
    Shutdown { thermal: bool, why: String },
    Log(String),
}

impl Step {
    /// The sentence of a notice (empty for other steps).
    pub fn text(&self) -> String {
        let mut t = String::new();
        if let Step::Note { code, arg, subject } = self { wire::note_render(*code, *arg, subject, &mut t); }
        t
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Thermal { #[default] Off, Armed { since: u64 }, ShutdownSent }
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Battery { #[default] Off, SleepAsked { at: u64 }, ShutdownSent }

#[derive(Default)]
pub struct Emergency {
    thermal: Thermal,
    battery: Battery,
    warned_low: bool,
    pub events: u32,
}

impl Emergency {
    pub fn new() -> Self { Self::default() }

    /// One step with the current decision. `what` names the hot zone or the battery for the notices.
    /// `sleep_failed` is true right after a sleep that did not happen.
    pub fn step(&mut self, now: u64, d: &PolicyDecision, zone: &str, battery: &str, sleep_failed: bool) -> Vec<Step> {
        let mut out = Vec::new();
        match self.thermal {
            Thermal::Off if d.thermal_shutdown_required => {
                self.thermal = Thermal::Armed { since: now };
                self.events += 1;
                out.push(Step::Note { code: wire::NOTE_THERMAL_CRITICAL, arg: THERMAL_GRACE_MS / 1000, subject: String::from(zone) });
                out.push(Step::Log(format!("thermal emergency: {} critical; emergency policy sent, power-off in {} s", zone, THERMAL_GRACE_MS / 1000)));
            }
            Thermal::Armed { .. } if !d.thermal_shutdown_required => {
                self.thermal = Thermal::Off;
                out.push(Step::Log(format!("thermal emergency called off: {} below its critical point again", zone)));
                out.push(Step::Note { code: wire::NOTE_THERMAL_COOLED, arg: 0, subject: String::from(zone) });
            }
            Thermal::Armed { since } if now.saturating_sub(since) >= THERMAL_GRACE_MS => {
                self.thermal = Thermal::ShutdownSent;
                out.push(Step::Shutdown { thermal: true, why: format!("{} at its critical temperature", zone) });
            }
            _ => {}
        }
        if d.battery_warning && !self.warned_low && !d.request_low_battery_sleep {
            self.warned_low = true;
            out.push(Step::Note { code: wire::NOTE_BATTERY_LOW, arg: 0, subject: String::from(battery) });
        }
        if !d.battery_warning && !d.request_low_battery_sleep { self.warned_low = false; }
        match self.battery {
            Battery::Off if d.request_low_battery_sleep => {
                self.battery = Battery::SleepAsked { at: now };
                self.events += 1;
                out.push(Step::Note { code: wire::NOTE_BATTERY_CRITICAL, arg: 0, subject: String::from(battery) });
                out.push(Step::Sleep(format!("{} critically low", battery)));
            }
            Battery::SleepAsked { .. } if !d.request_low_battery_sleep => {
                self.battery = Battery::Off;
                out.push(Step::Log(format!("battery emergency over: {} charging or above its critical level", battery)));
            }
            Battery::SleepAsked { at } if sleep_failed || now.saturating_sub(at) >= BATTERY_SLEEP_WAIT_MS => {
                self.battery = Battery::ShutdownSent;
                let why = if sleep_failed { "sleep was not possible" } else { "still awake after the sleep request" };
                out.push(Step::Shutdown { thermal: false, why: format!("{} critically low and {}", battery, why) });
            }
            _ => {}
        }
        out
    }

    /// After a wake: a battery still critical is asked about again (from the sleep step).
    pub fn woke(&mut self, now: u64) {
        if let Battery::SleepAsked { .. } = self.battery { self.battery = Battery::SleepAsked { at: now }; }
    }

    pub fn status(&self, now: u64) -> String {
        let t = match self.thermal {
            Thermal::Off => String::from("none"),
            Thermal::Armed { since } => format!("ARMED, power-off in {} ms", (since + THERMAL_GRACE_MS).saturating_sub(now)),
            Thermal::ShutdownSent => String::from("power-off requested"),
        };
        let b = match self.battery {
            Battery::Off => String::from("none"),
            Battery::SleepAsked { at } => format!("sleep requested {} s ago", now.saturating_sub(at) / 1000),
            Battery::ShutdownSent => String::from("power-off requested"),
        };
        format!("emergency  thermal {}; battery {}; {} emergency(ies) since start", t, b, self.events)
    }

    pub fn active(&self) -> bool { self.thermal != Thermal::Off || self.battery != Battery::Off }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::{resolve, PolicyConfig, PolicyInput};
    use crate::types::PowerSource;

    fn d(temp: Option<i32>, battery: Option<u8>) -> PolicyDecision {
        resolve(&PolicyConfig::default(), PolicyInput { temperature_millicelsius: temp, battery_percent: battery, ..PolicyInput::new(PowerSource::Battery) })
    }
    fn shutdowns(v: &[Step]) -> usize { v.iter().filter(|s| matches!(s, Step::Shutdown { .. })).count() }

    #[test] fn thermal_emergency_notifies_then_shuts_down() {
        let mut e = Emergency::new();
        let hot = d(Some(101_000), Some(80));
        let s = e.step(0, &hot, "TZ01", "BAT0", false);
        assert!(s.iter().any(|x| matches!(x, Step::Note { code: wire::NOTE_THERMAL_CRITICAL, .. })));
        assert_eq!(shutdowns(&s), 0);
        assert_eq!(shutdowns(&e.step(THERMAL_GRACE_MS - 1, &hot, "TZ01", "BAT0", false)), 0);
        assert_eq!(shutdowns(&e.step(THERMAL_GRACE_MS, &hot, "TZ01", "BAT0", false)), 1);
        assert_eq!(shutdowns(&e.step(THERMAL_GRACE_MS + 1, &hot, "TZ01", "BAT0", false)), 0);
    }
    #[test] fn cooling_calls_the_thermal_emergency_off() {
        let mut e = Emergency::new();
        e.step(0, &d(Some(101_000), Some(80)), "TZ01", "BAT0", false);
        let s = e.step(1000, &d(Some(80_000), Some(80)), "TZ01", "BAT0", false);
        assert!(s.iter().any(|x| matches!(x, Step::Log(l) if l.contains("called off"))));
        assert_eq!(shutdowns(&e.step(10_000, &d(Some(80_000), Some(80)), "TZ01", "BAT0", false)), 0);
    }
    #[test] fn battery_warns_sleeps_then_powers_off() {
        let mut e = Emergency::new();
        let s = e.step(0, &d(None, Some(15)), "TZ01", "BAT0", false);
        assert!(s.iter().any(|x| matches!(x, Step::Note { .. } if x.text() == "BAT0 is low; connect the charger")));
        assert!(e.step(1, &d(None, Some(15)), "TZ01", "BAT0", false).is_empty());
        let s = e.step(2, &d(None, Some(5)), "TZ01", "BAT0", false);
        assert!(s.iter().any(|x| matches!(x, Step::Sleep(_))));
        assert_eq!(shutdowns(&e.step(3, &d(None, Some(5)), "TZ01", "BAT0", false)), 0);
        assert_eq!(shutdowns(&e.step(2 + BATTERY_SLEEP_WAIT_MS, &d(None, Some(5)), "TZ01", "BAT0", false)), 1);
    }
    #[test] fn notices_are_rendered_from_codes_only() {
        let mut t = String::new();
        assert!(!wire::note_render(99, 0, "the battery", &mut t) && t.is_empty());
        assert!(!wire::note_render(wire::NOTE_BATTERY_LOW, 0, "", &mut t));
        assert!(!wire::note_render(wire::NOTE_BATTERY_LOW, 0, "bad\x1b[2J", &mut t));
        assert!(!wire::note_render(wire::NOTE_THERMAL_CRITICAL, 100_000, "TZ01", &mut t));
        assert!(wire::note_render(wire::NOTE_THERMAL_CRITICAL, 5, "thermal zone 1", &mut t));
        assert_eq!(t, "thermal zone 1 is at its critical temperature; shutting down in 5 s");
    }
    #[test] fn a_failed_sleep_powers_off_at_once() {
        let mut e = Emergency::new();
        e.step(0, &d(None, Some(5)), "TZ01", "BAT0", false);
        assert_eq!(shutdowns(&e.step(10, &d(None, Some(5)), "TZ01", "BAT0", true)), 1);
    }
    #[test] fn unknown_battery_starts_nothing() {
        let mut e = Emergency::new();
        assert!(e.step(0, &d(None, None), "TZ01", "BAT0", false).is_empty());
        assert!(!e.active());
    }
}
