use powerd::platform::{apply, PowerPlatform};
use powerd::graph::PowerGraph;
use powerd::*;

fn core() -> PowerCore {
    PowerCore::new(Config::default(), 0, PowerSource::Ac)
}
fn t(n: u64) -> AckToken { AckToken(n) }

#[test]
fn idle_sleep_vetoed_by_assertion_then_allowed() {
    let mut c = core();
    let id = c.create_assertion(0, 7, AssertKind::PreventUserIdleSystemSleep, "download", None).unwrap();
    c.take_actions();
    c.on_event(1, PowerEvent::CanSleep { token: t(1) });
    assert_eq!(c.take_actions(), vec![Action::Deny(t(1))]);
    c.release_assertion(7, id).unwrap();
    assert_eq!(c.take_actions(), vec![Action::SetPlatformAssertion { kind: AssertKind::PreventUserIdleSystemSleep, on: false }]);
    c.on_event(2, PowerEvent::CanSleep { token: t(2) });
    assert_eq!(c.take_actions(), vec![Action::Allow(t(2))]);
}

#[test]
fn forced_sleep_is_never_denied_and_waits_for_hooks() {
    let mut c = core();
    c.create_assertion(0, 7, AssertKind::PreventSystemSleep, "render", None).unwrap();
    c.register_hook(3);
    c.take_actions();
    c.on_event(10, PowerEvent::WillSleep { token: t(9), reason: SleepReason::LidClosed });
    let a = c.take_actions();
    assert_eq!(a, vec![Action::Notify { client: 3, phase: Phase::WillSleep, seq: 1 }]);
    c.client_ack(50, 3, 1);
    assert_eq!(c.take_actions(), vec![Action::Allow(t(9))]);
    assert!(matches!(c.state(), State::Asleep { .. }));
}

#[test]
fn slow_hook_times_out_and_sleep_proceeds() {
    let mut c = core();
    c.register_hook(3);
    c.register_hook(4);
    c.on_event(0, PowerEvent::WillSleep { token: t(1), reason: SleepReason::Idle });
    c.take_actions();
    c.client_ack(100, 3, 1);
    assert_eq!(c.next_deadline(), Some(20_000));
    c.tick(19_999);
    assert!(c.take_actions().is_empty());
    c.tick(20_000);
    assert_eq!(c.take_actions(), vec![Action::HookTimedOut { client: 4 }, Action::Allow(t(1))]);
}

#[test]
fn dead_hook_client_does_not_stall_sleep() {
    let mut c = core();
    c.register_hook(3);
    c.on_event(0, PowerEvent::WillSleep { token: t(1), reason: SleepReason::Idle });
    c.take_actions();
    c.client_died(5, 3);
    assert_eq!(c.take_actions(), vec![Action::Allow(t(1))]);
}

#[test]
fn stale_ack_from_previous_cycle_is_ignored() {
    let mut c = core();
    c.register_hook(3);
    c.on_event(0, PowerEvent::WillSleep { token: t(1), reason: SleepReason::Idle });
    c.take_actions();
    c.client_ack(1, 3, 99);
    assert!(c.take_actions().is_empty());
}

#[test]
fn dark_wake_times_out_unless_held() {
    let mut c = core();
    c.on_event(0, PowerEvent::WillSleep { token: t(1), reason: SleepReason::Idle });
    c.on_event(100, PowerEvent::WillPowerOn);
    c.on_event(200, PowerEvent::HasPoweredOn { wake: WakeKind::Dark });
    c.take_actions();
    let id = c.create_assertion(300, 5, AssertKind::PreventUserIdleSystemSleep, "backup", None).unwrap();
    c.take_actions();
    c.tick(45_200);
    assert!(c.take_actions().is_empty(), "held assertion keeps the dark wake open");
    c.release_assertion(5, id).unwrap();
    c.take_actions();
    c.tick(45_300);
    assert_eq!(c.take_actions(), vec![Action::RequestSleep(SleepReason::DarkWakeExpired)]);
    c.tick(60_000);
    assert!(c.take_actions().is_empty(), "sleep is requested only once");
}

#[test]
fn user_activity_promotes_dark_wake() {
    let mut c = core();
    c.on_event(0, PowerEvent::WillPowerOn);
    c.on_event(1, PowerEvent::HasPoweredOn { wake: WakeKind::Dark });
    c.on_event(2, PowerEvent::UserActivity);
    assert!(matches!(c.state(), State::Awake { .. }));
    c.tick(100_000);
    assert!(!c.take_actions().iter().any(|a| matches!(a, Action::RequestSleep(_))));
}

#[test]
fn prevent_system_sleep_only_counts_on_ac() {
    let mut c = core();
    c.create_assertion(0, 5, AssertKind::PreventSystemSleep, "x", None).unwrap();
    assert_eq!(c.take_actions(), vec![Action::SetPlatformAssertion { kind: AssertKind::PreventSystemSleep, on: true }]);
    c.on_event(1, PowerEvent::PowerSourceChanged(PowerSource::Battery));
    // The source change also re-resolves the system policy (battery mode); only the assertion matters here.
    let acts: Vec<Action> = c.take_actions().into_iter().filter(|a| !matches!(a, Action::PolicyUpdated(_))).collect();
    assert_eq!(acts, vec![Action::SetPlatformAssertion { kind: AssertKind::PreventSystemSleep, on: false }]);
    c.on_event(2, PowerEvent::CanSleep { token: t(1) });
    assert_eq!(c.take_actions(), vec![Action::Allow(t(1))]);
}

#[test]
fn timeout_watchdog_and_ownership() {
    let mut cfg = Config::default();
    cfg.assertion_max_age_ms = Some(1000);
    let mut c = PowerCore::new(cfg, 0, PowerSource::Ac);
    let timed = c.create_assertion(0, 5, AssertKind::PreventDisplaySleep, "t", Some(100)).unwrap();
    let old = c.create_assertion(0, 6, AssertKind::PreventUserIdleSystemSleep, "leak", None).unwrap();
    let sys = c.create_assertion(0, SYSTEM_CLIENT, AssertKind::PreventSystemSleep, "sys", None).unwrap();
    c.take_actions();
    assert_eq!(c.release_assertion(9, old), Err(PowerError::NotOwner));
    c.tick(100);
    assert!(c.assertions().len() == 2);
    assert_eq!(c.release_assertion(5, timed), Err(PowerError::NoSuchAssertion));
    assert_eq!(c.audit(500, 400).len(), 2);
    c.take_actions();
    c.tick(1000);
    let a = c.take_actions();
    assert!(a.contains(&Action::AssertionForceReleased { id: old, owner: 6, kind: AssertKind::PreventUserIdleSystemSleep }));
    assert_eq!(c.assertions().len(), 1);
    let _ = sys;
}

#[test]
fn per_client_limit() {
    let mut cfg = Config::default();
    cfg.per_client_assertion_limit = 2;
    let mut c = PowerCore::new(cfg, 0, PowerSource::Ac);
    for _ in 0..2 { c.create_assertion(0, 5, AssertKind::PreventDisplaySleep, "a", None).unwrap(); }
    assert_eq!(c.create_assertion(0, 5, AssertKind::PreventDisplaySleep, "a", None), Err(PowerError::TooManyAssertions));
    assert_eq!(c.create_assertion(0, 5, AssertKind::PreventDisplaySleep, "", None), Err(PowerError::EmptyName));
}

#[test]
fn wake_race_during_sleep_transition_releases_token() {
    let mut c = core();
    c.register_hook(3);
    c.on_event(0, PowerEvent::WillSleep { token: t(1), reason: SleepReason::Idle });
    c.take_actions();
    c.on_event(5, PowerEvent::WillPowerOn);
    let a = c.take_actions();
    assert!(a.contains(&Action::Allow(t(1))));
    assert!(matches!(c.state(), State::Waking { .. }));
    c.on_event(6, PowerEvent::HasPoweredOn { wake: WakeKind::Full });
    assert!(matches!(c.state(), State::Awake { .. }));
}

#[test]
fn graph_orders_and_invariants() {
    let mut g = PowerGraph::new();
    let root = g.add("root", None, 2).unwrap();
    let bus = g.add("pci", Some(root), 2).unwrap();
    let nic = g.add("e1000", Some(bus), 2).unwrap();
    let names = |v: Vec<powerd::graph::NodeId>| v.iter().map(|i| g.node(*i).unwrap().name.clone()).collect::<Vec<_>>();
    assert_eq!(names(g.sleep_order()), ["e1000", "pci", "root"]);
    assert_eq!(names(g.wake_order()), ["root", "pci", "e1000"]);
    assert!(g.set_state(bus, 0).is_err(), "parent cannot sleep under an awake child");
    g.set_state(nic, 0).unwrap();
    g.set_state(bus, 0).unwrap();
    assert!(g.set_state(nic, 1).is_err(), "child cannot exceed parent");
    assert!(g.set_state(nic, 9).is_err());
    assert!(g.add("second-root", None, 1).is_err());
    g.wake_all();
    assert!(!g.quiesced());
    g.sleep_all();
    assert!(g.quiesced());
}

// A trivial in-memory backend proves the trait and `apply` fit together.
#[derive(Default)]
struct Mock { log: Vec<String> }
impl PowerPlatform for Mock {
    fn next_event(&mut self) -> Option<PowerEvent> { None }
    fn allow(&mut self, t: AckToken) { self.log.push(format!("allow {}", t.0)); }
    fn deny(&mut self, t: AckToken) { self.log.push(format!("deny {}", t.0)); }
    fn request_sleep(&mut self, _: SleepReason) { self.log.push("sleep".into()); }
    fn set_platform_assertion(&mut self, k: AssertKind, on: bool) { self.log.push(format!("{:?}={}", k, on)); }
    fn snapshot_graph(&mut self) -> PowerGraph { PowerGraph::new() }
}

#[test]
fn apply_routes_platform_actions_and_returns_client_ones() {
    let mut c = core();
    c.register_hook(3);
    let mut m = Mock::default();
    c.on_event(0, PowerEvent::CanSleep { token: t(1) });
    c.on_event(0, PowerEvent::WillSleep { token: t(2), reason: SleepReason::Idle });
    let rest = apply(&mut m, c.take_actions());
    assert_eq!(m.log, ["allow 1"]);
    assert_eq!(rest, vec![Action::Notify { client: 3, phase: Phase::WillSleep, seq: 1 }]);
}

#[test]
fn central_policy_recomputes_on_source_and_telemetry_changes() {
    let mut c = core();
    assert_eq!(c.policy_decision().mode, powerd::policy::PowerMode::Balanced);
    c.on_event(1, PowerEvent::PowerSourceChanged(PowerSource::Battery));
    let sparing = |c: &PowerCore, mech: u64| powerd::provider::values(&c.policy_decision(), mech).display_sparing;
    assert_eq!(c.policy_decision().mode, powerd::policy::PowerMode::PowerSaver);
    // The desktop goes by the mode, and only the provider that has the display is told.
    assert_eq!((sparing(&c, powerd::wire::MECH_DISPLAY), sparing(&c, powerd::wire::MECH_CPU_CAP)), (Some(true), None));
    assert!(c.take_actions().iter().any(|a| matches!(a, Action::PolicyUpdated(p) if p.mode == powerd::policy::PowerMode::PowerSaver)));
    c.update_policy_telemetry(Some(5), Some(92_000), Some(powerd::policy::PowerMode::Performance));
    let p = c.policy_decision();
    assert_eq!(p.mode, powerd::policy::PowerMode::PowerSaver);
    // 2 C into the default 90..100 C hot range: 75 - 25 * 2 / 10.
    assert_eq!(p.cpu_performance_cap, 70);
    assert!(p.request_low_battery_sleep);
}

#[test]
fn invalid_policy_config_is_not_activated() {
    let mut c = core();
    let before = c.policy_decision();
    let mut cfg = powerd::policy::PolicyConfig::default();
    cfg.critical_battery_percent = cfg.low_battery_percent;
    assert_eq!(c.set_policy_config(cfg), Err(powerd::policy::ConfigError::BatteryThresholdOrder));
    assert_eq!(c.policy_decision(), before);
}

#[test]
fn display_assertion_reaches_the_policy() {
    let mut c = core();
    assert_ne!(c.policy_decision().display_idle_ms, 0);
    let id = c.create_assertion(0, 5, AssertKind::PreventDisplaySleep, "video", None).unwrap();
    assert_eq!(c.policy_decision().display_idle_ms, 0);
    assert!(c.take_actions().iter().any(|a| matches!(a, Action::PolicyUpdated(p) if p.display_held)));
    c.release_assertion(5, id).unwrap();
    assert_ne!(c.policy_decision().display_idle_ms, 0);
}

#[test]
fn telemetry_summary_drives_source_and_thermal_policy() {
    use powerd::telemetry::Summary;
    let mut c = core();
    c.update_telemetry(&Summary { source: Some(PowerSource::Battery), battery_percent: Some(75), temp_mc: Some(92_500),
        passive_mc: Some(85_000), critical_mc: Some(100_000), zone: Some(1), ..Summary::default() });
    let p = c.policy_decision();
    assert_eq!(c.source(), PowerSource::Battery);
    assert_eq!(p.thermal, powerd::policy::ThermalState::Hot);
    assert_eq!(p.cpu_performance_cap, 63);
    // Stale telemetry keeps the source and holds the last thermal state (a restriction is not lifted on silence).
    c.update_telemetry(&Summary { stale: true, ..Summary::default() });
    assert_eq!(c.source(), PowerSource::Battery);
    assert_eq!(c.policy_decision().thermal, powerd::policy::ThermalState::Hot);
    assert!(c.thermal_held());
    assert_eq!(c.policy_decision().request_low_battery_sleep, false);
    // A fresh set without zones (no thermal hardware) clears it.
    c.update_telemetry(&Summary { source: Some(PowerSource::Ac), ..Summary::default() });
    assert_eq!(c.policy_decision().thermal, powerd::policy::ThermalState::Normal);
    assert!(!c.thermal_held());
}
