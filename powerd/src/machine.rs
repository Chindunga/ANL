//! Sleep/wake state machine and policy.
//!
//! ```text
//!            WillSleep (hooks)            ack all / deadline
//!  Awake ───────────────────────► Sleeping ────────────────► Asleep
//!    ▲  ▲                                                       │
//!    │  └── UserActivity ── DarkWake ◄── HasPoweredOn(Dark) ◄── Waking ◄─ WillPowerOn
//!    └───────────────────────────────── HasPoweredOn(Full) ──────┘
//! ```
use crate::assertion::AssertionTable;
use crate::types::*;
use crate::policy::{self, PolicyConfig, PolicyDecision, PolicyInput};
use alloc::collections::BTreeSet;
use alloc::vec::Vec;

#[derive(Clone, Debug)]
pub struct Config {
    /// How long a dark wake may last with nothing holding it open.
    pub dark_wake_budget_ms: u64,
    /// How long clients get to acknowledge WillSleep. Keep this below the
    /// platform's own deadline so we always answer in time.
    pub hook_deadline_ms: u64,
    /// Assertions older than this (non-system owners) are force-released.
    pub assertion_max_age_ms: Option<u64>,
    pub per_client_assertion_limit: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            dark_wake_budget_ms: 45_000,
            hook_deadline_ms: 20_000,
            assertion_max_age_ms: None,
            per_client_assertion_limit: 64,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Awake { since: u64 },
    DarkWake { since: u64, deadline: u64, sleep_requested: bool },
    Sleeping { token: AckToken, reason: SleepReason, deadline: u64, seq: u64, waiting: BTreeSet<ClientId> },
    Asleep { since: u64 },
    Waking { since: u64 },
}

pub struct PowerCore {
    cfg: Config,
    state: State,
    table: AssertionTable,
    hooks: BTreeSet<ClientId>,
    source: PowerSource,
    platform_mask: u8,
    policy_cfg: PolicyConfig,
    policy_input: PolicyInput,
    policy_decision: PolicyDecision,
    /// The thermal input is the last known one: its readings went stale.
    thermal_held: bool,
    seq: u64,
    out: Vec<Action>,
}

impl PowerCore {
    pub fn new(cfg: Config, now: u64, source: PowerSource) -> Self {
        Self {
            cfg,
            state: State::Awake { since: now },
            table: AssertionTable::new(),
            hooks: BTreeSet::new(),
            source,
            platform_mask: 0,
            policy_cfg: PolicyConfig::default(),
            policy_input: PolicyInput::new(source),
            policy_decision: policy::resolve(&PolicyConfig::default(), PolicyInput::new(source)),
            thermal_held: false,
            seq: 0,
            out: Vec::new(),
        }
    }

    pub fn state(&self) -> &State {
        &self.state
    }
    pub fn assertions(&self) -> &AssertionTable {
        &self.table
    }
    pub fn config(&self) -> &Config {
        &self.cfg
    }
    /// Change the policy at run time (settings). A new hook deadline applies from the next sleep notice.
    pub fn config_mut(&mut self) -> &mut Config {
        &mut self.cfg
    }
    /// Clients registered for lifecycle notices.
    pub fn hooks(&self) -> usize {
        self.hooks.len()
    }
    pub fn source(&self) -> PowerSource {
        self.source
    }
    /// Current resolved system policy. This is a requested profile, not hardware-confirmed state.
    pub fn policy_decision(&self) -> PolicyDecision { self.policy_decision }
    /// Replace policy settings after validation; emits a provider update when accepted.
    pub fn set_policy_config(&mut self, cfg: PolicyConfig) -> Result<(), policy::ConfigError> {
        cfg.validate()?;
        self.policy_cfg = cfg;
        self.recompute_policy();
        Ok(())
    }
    /// Update telemetry. Unknown values remain unknown; no synthetic readings are substituted.
    pub fn update_policy_telemetry(&mut self, battery_percent: Option<u8>, temperature_millicelsius: Option<i32>, requested_mode: Option<policy::PowerMode>) {
        self.policy_input.battery_percent = battery_percent.map(|v| v.min(100));
        self.policy_input.temperature_millicelsius = temperature_millicelsius;
        self.policy_input.requested_mode = requested_mode;
        self.recompute_policy();
    }
    /// Update every telemetry-derived input at once (from `telemetry::Store::summary`). The power source, the
    /// requested mode, the display assertion and the previous thermal state stay the core's own.
    pub fn update_telemetry(&mut self, t: &crate::telemetry::Summary) {
        if let Some(src) = t.source {
            if src != self.source { self.source = src; self.sync_platform(); }
        }
        let i = &mut self.policy_input;
        i.battery_percent = t.battery_percent;
        i.battery_critical_flag = t.battery_critical;
        i.battery_charging = t.battery_charging;
        // Temperature readings that went stale do not lift a thermal restriction: the last known zone stays
        // in force (and is reported as held) until a fresh reading comes. Missing from the start is unknown.
        if t.temp_mc.is_some() || !t.stale {
            i.temperature_millicelsius = t.temp_mc;
            i.passive_millicelsius = t.passive_mc;
            i.critical_trip_millicelsius = t.critical_mc;
            self.thermal_held = false;
        } else {
            self.thermal_held = i.temperature_millicelsius.is_some();
        }
        self.recompute_policy();
    }
    /// The configuration in force.
    pub fn policy_config(&self) -> PolicyConfig { self.policy_cfg }
    /// A user or admin power mode; `None` goes back to the AC/battery default.
    pub fn set_requested_mode(&mut self, m: Option<policy::PowerMode>) { self.policy_input.requested_mode = m; self.recompute_policy(); }
    pub fn policy_input(&self) -> PolicyInput { self.policy_input }
    /// True while the thermal state comes from readings that have gone stale.
    pub fn thermal_held(&self) -> bool { self.thermal_held }
    fn recompute_policy(&mut self) {
        self.policy_input.source = self.source;
        self.policy_input.previous_thermal = self.policy_decision.thermal;
        self.policy_input.display_held = self.platform_mask & AssertKind::PreventDisplaySleep.bit() != 0;
        let next = policy::resolve(&self.policy_cfg, self.policy_input);
        if next != self.policy_decision {
            self.policy_decision = next;
            self.out.push(Action::PolicyUpdated(next));
        }
    }

    /// Drain the actions produced since the last call.
    pub fn take_actions(&mut self) -> Vec<Action> {
        core::mem::take(&mut self.out)
    }

    /// Earliest time the caller must call [`tick`](Self::tick), if any.
    pub fn next_deadline(&self) -> Option<u64> {
        let s = match &self.state {
            State::Sleeping { deadline, .. } => Some(*deadline),
            State::DarkWake { deadline, sleep_requested: false, .. } => Some(*deadline),
            _ => None,
        };
        [s, self.table.next_expiry()].into_iter().flatten().min()
    }

    fn ac(&self) -> bool {
        self.source == PowerSource::Ac
    }

    /// Does any live assertion block idle sleep right now?
    pub fn blocks_idle_sleep(&self) -> bool {
        self.table.held(AssertKind::PreventUserIdleSystemSleep)
            || (self.table.held(AssertKind::PreventSystemSleep) && self.ac())
    }

    fn effective_mask(&self) -> u8 {
        let mut m = self.table.mask();
        if !self.ac() {
            m &= !AssertKind::PreventSystemSleep.bit();
        }
        m
    }

    fn sync_platform(&mut self) {
        let want = self.effective_mask();
        let diff = want ^ self.platform_mask;
        if diff == 0 {
            return;
        }
        for k in AssertKind::ALL {
            if diff & k.bit() != 0 {
                self.out.push(Action::SetPlatformAssertion { kind: k, on: want & k.bit() != 0 });
            }
        }
        self.platform_mask = want;
        if diff & AssertKind::PreventDisplaySleep.bit() != 0 { self.recompute_policy(); }
    }

    // ---- clients ----

    /// Register for pre-sleep hooks. The client must `client_ack` WillSleep.
    pub fn register_hook(&mut self, c: ClientId) {
        self.hooks.insert(c);
    }

    pub fn unregister_hook(&mut self, now: u64, c: ClientId) {
        self.hooks.remove(&c);
        self.drop_waiter(now, c);
    }

    pub fn create_assertion(
        &mut self,
        now: u64,
        client: ClientId,
        kind: AssertKind,
        name: &str,
        timeout_ms: Option<u64>,
    ) -> Result<AssertId, PowerError> {
        let id = self.table.create(now, client, kind, name, timeout_ms, self.cfg.per_client_assertion_limit)?;
        self.sync_platform();
        Ok(id)
    }

    pub fn release_assertion(&mut self, client: ClientId, id: AssertId) -> Result<(), PowerError> {
        self.table.release(client, id)?;
        self.sync_platform();
        Ok(())
    }

    /// A client exited or crashed: drop its hooks and assertions.
    pub fn client_died(&mut self, now: u64, c: ClientId) {
        self.hooks.remove(&c);
        self.table.remove_owned_by(c);
        self.drop_waiter(now, c);
        self.sync_platform();
    }

    /// Client finished quiescing for the WillSleep with this `seq`.
    pub fn client_ack(&mut self, now: u64, c: ClientId, seq: u64) {
        if let State::Sleeping { seq: s, waiting, .. } = &mut self.state {
            if *s == seq {
                waiting.remove(&c);
            }
        }
        self.finish_if_ready(now);
    }

    fn drop_waiter(&mut self, now: u64, c: ClientId) {
        if let State::Sleeping { waiting, .. } = &mut self.state {
            waiting.remove(&c);
        }
        self.finish_if_ready(now);
    }

    fn finish_if_ready(&mut self, now: u64) {
        if let State::Sleeping { token, waiting, .. } = &self.state {
            if waiting.is_empty() {
                let t = *token;
                self.out.push(Action::Allow(t));
                self.state = State::Asleep { since: now };
            }
        }
    }

    // ---- platform events ----

    pub fn on_event(&mut self, now: u64, ev: PowerEvent) {
        match ev {
            PowerEvent::CanSleep { token } => {
                if self.blocks_idle_sleep() {
                    self.out.push(Action::Deny(token));
                } else {
                    self.out.push(Action::Allow(token));
                }
            }
            PowerEvent::WillSleep { token, reason } => self.will_sleep(now, token, reason),
            PowerEvent::WillPowerOn => self.will_power_on(now),
            PowerEvent::HasPoweredOn { wake } => self.has_powered_on(now, wake),
            PowerEvent::UserActivity => {
                if matches!(self.state, State::DarkWake { .. }) {
                    self.state = State::Awake { since: now };
                }
            }
            PowerEvent::PowerSourceChanged(s) => {
                self.source = s;
                self.sync_platform();
                self.recompute_policy();
            }
        }
    }

    fn will_sleep(&mut self, now: u64, token: AckToken, reason: SleepReason) {
        if matches!(self.state, State::Sleeping { .. } | State::Asleep { .. } | State::Waking { .. }) {
            self.out.push(Action::Anomaly("WillSleep while not awake"));
            self.out.push(Action::Allow(token));
            return;
        }
        if self.hooks.is_empty() {
            self.out.push(Action::Allow(token));
            self.state = State::Asleep { since: now };
            return;
        }
        self.seq += 1;
        let seq = self.seq;
        for &client in &self.hooks {
            self.out.push(Action::Notify { client, phase: Phase::WillSleep, seq });
        }
        self.state = State::Sleeping {
            token,
            reason,
            deadline: now.saturating_add(self.cfg.hook_deadline_ms),
            seq,
            waiting: self.hooks.clone(),
        };
    }

    fn will_power_on(&mut self, now: u64) {
        match &self.state {
            State::Sleeping { token, .. } => {
                // Wake raced the sleep: release the platform, then wake.
                let t = *token;
                self.out.push(Action::Anomaly("WillPowerOn during sleep transition"));
                self.out.push(Action::Allow(t));
            }
            State::Asleep { .. } => {}
            _ => self.out.push(Action::Anomaly("WillPowerOn while not asleep")),
        }
        self.state = State::Waking { since: now };
        self.notify_all(Phase::WillPowerOn);
    }

    fn has_powered_on(&mut self, now: u64, wake: WakeKind) {
        if !matches!(self.state, State::Waking { .. }) {
            self.out.push(Action::Anomaly("HasPoweredOn without WillPowerOn"));
        }
        self.state = match wake {
            WakeKind::Full => State::Awake { since: now },
            WakeKind::Dark => State::DarkWake {
                since: now,
                deadline: now.saturating_add(self.cfg.dark_wake_budget_ms),
                sleep_requested: false,
            },
        };
        self.notify_all(Phase::HasPoweredOn(wake));
    }

    fn notify_all(&mut self, phase: Phase) {
        for &client in &self.hooks {
            self.out.push(Action::Notify { client, phase, seq: 0 });
        }
    }

    // ---- time ----

    pub fn tick(&mut self, now: u64) {
        let mut changed = !self.table.take_expired(now).is_empty();

        if let Some(max) = self.cfg.assertion_max_age_ms {
            for a in self.table.take_overage(now, max) {
                self.out.push(Action::AssertionForceReleased { id: a.id, owner: a.owner, kind: a.kind });
                changed = true;
            }
        }
        if changed {
            self.sync_platform();
        }

        match &mut self.state {
            State::Sleeping { deadline, waiting, token, .. } if now >= *deadline => {
                let t = *token;
                let late: Vec<ClientId> = waiting.iter().copied().collect();
                for client in late {
                    self.out.push(Action::HookTimedOut { client });
                }
                self.out.push(Action::Allow(t));
                self.state = State::Asleep { since: now };
            }
            State::DarkWake { deadline, sleep_requested, .. } if now >= *deadline && !*sleep_requested => {
                if !self.blocks_idle_sleep() {
                    if let State::DarkWake { sleep_requested, .. } = &mut self.state {
                        *sleep_requested = true;
                    }
                    self.out.push(Action::RequestSleep(SleepReason::DarkWakeExpired));
                }
            }
            _ => {}
        }
    }

    /// Assertions held at least `min_age_ms`, oldest data for drain reports.
    pub fn audit(&self, now: u64, min_age_ms: u64) -> Vec<AuditEntry> {
        self.table.audit(now, min_age_ms)
    }
}
