//! Provider orchestration: one power authority, several mechanism providers.
//!
//! Each policy decision becomes a generation. Every provider that supports a mechanism the decision
//! touches gets a request (a fresh request id, the generation, the mechanisms and the values) and must
//! acknowledge it with what it applied, what it does not support and what failed, plus the state it read
//! back. A request not acknowledged within its deadline is sent again, up to `PROVIDER_TRIES` times; then
//! its mechanisms are marked failed. An acknowledgement for an unknown request, an old generation or from
//! the wrong provider is refused and counted. A mechanism no provider claims is unsupported; one whose
//! provider has not answered is pending; one never requested is unknown. Nothing is reported as applied
//! without an acknowledgement.
use crate::policy::PolicyDecision;
use crate::wire::{self, Observed};
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MechState { Unknown, Requested, Pending, Applied, Unsupported, Failed }
impl MechState {
    pub fn name(self) -> &'static str {
        match self { MechState::Unknown => "unknown", MechState::Requested => "requested", MechState::Pending => "pending",
            MechState::Applied => "applied", MechState::Unsupported => "unsupported", MechState::Failed => "failed" }
    }
}

/// A request to send to a provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request { pub provider: u32, pub id: u64, pub generation: u64, pub mechanisms: u64, pub values: Observed }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AckOutcome { Accepted, Busy, UnknownProvider, UnknownRequest, StaleGeneration, BadPayload }

#[derive(Clone, Debug)]
pub struct Provider {
    pub id: u32,
    pub name: String,
    pub caps: u64,
    pub version: u64,
    /// Step of its CPU cap in tenths of a percent (125: 12.5%); 0 when exact or not offered.
    pub cap_step: u64,
    pending: Option<(Request, u64, u32)>,
    /// Per mechanism bit: the state, the generation it refers to.
    state: [(MechState, u64); 5],
    pub observed: Observed,
    pub acks: u64,
    pub failures: u64,
    pub last_ack_at: Option<u64>,
    pub last_error: Option<String>,
}

pub struct Orchestrator {
    providers: Vec<Provider>,
    pub generation: u64,
    next_id: u64,
    requested: Option<(PolicyDecision, u64)>,
    pub refused: u64,
    pub history: VecDeque<String>,
}

pub const HISTORY_MAX: usize = 16;

fn bit_index(m: u64) -> usize { m.trailing_zeros() as usize }

/// The requested values a decision gives for `mechanisms`.
pub fn values(d: &PolicyDecision, mechanisms: u64) -> Observed {
    let has = |m| mechanisms & m != 0;
    Observed {
        cpu_cap: has(wire::MECH_CPU_CAP).then_some(d.cpu_performance_cap),
        runtime_pm: has(wire::MECH_RUNTIME_PM).then_some(d.runtime_device_pm),
        display_idle_ms: has(wire::MECH_DISPLAY).then_some(d.display_idle_ms.min(u32::MAX as u64) as u32),
        fan: has(wire::MECH_FAN).then_some(d.fan.code()),
        shutdown_armed: has(wire::MECH_THERMAL_SHUTDOWN).then_some(true),
        display_blanked: None,
        display_sparing: has(wire::MECH_DISPLAY).then_some(d.mode == crate::policy::PowerMode::PowerSaver),
    }
}

impl Orchestrator {
    /// `epoch` seeds generations and request ids, so a restarted daemon never reuses an old one (the
    /// daemon passes its start time in ms).
    pub fn new(epoch: u64) -> Self {
        Self { providers: Vec::new(), generation: epoch << 16, next_id: epoch << 16, requested: None, refused: 0, history: VecDeque::new() }
    }

    fn note(&mut self, now: u64, s: String) {
        if self.history.len() >= HISTORY_MAX { self.history.pop_front(); }
        self.history.push_back(format!("{} s: {}", now / 1000, s));
    }

    pub fn providers(&self) -> &[Provider] { &self.providers }

    /// A provider announced itself (or announced itself again after a restart). It gets the current
    /// generation at once.
    pub fn register(&mut self, now: u64, id: u32, name: &str, caps: u64, version: u64, cap_step: u64) -> Vec<Request> {
        let caps = caps & wire::MECH_ALL;
        self.providers.retain(|p| p.id != id);
        if self.providers.len() >= wire::PROVIDERS_MAX { self.refused += 1; return Vec::new(); }
        self.providers.push(Provider { id, name: String::from(name), caps, version, cap_step, pending: None, state: [(MechState::Unknown, 0); 5],
            observed: Observed::default(), acks: 0, failures: 0, last_ack_at: None, last_error: None });
        self.note(now, format!("provider {} '{}' registered: {}", id, name, mech_list(caps)));
        match self.requested { Some((d, _)) => self.send_to(now, id, d).into_iter().collect(), None => Vec::new() }
    }

    /// A provider went away: its mechanisms go back to unknown until it returns.
    pub fn lost(&mut self, now: u64, id: u32) {
        if let Some(i) = self.providers.iter().position(|p| p.id == id) {
            let p = self.providers.remove(i);
            self.note(now, format!("provider {} '{}' lost", id, p.name));
        }
    }

    /// A new decision: a new generation, a request to each provider concerned.
    pub fn decide(&mut self, now: u64, d: PolicyDecision) -> Vec<Request> {
        if self.requested.is_some_and(|(r, _)| r == d) { return Vec::new(); }
        self.generation += 1;
        self.requested = Some((d, self.generation));
        let g = self.generation;
        self.note(now, format!("generation {}: {} {}, CPU cap {}%, display idle {} s", g, d.mode.name(), d.thermal.name(), d.cpu_performance_cap, d.display_idle_ms / 1000));
        let ids: Vec<u32> = self.providers.iter().map(|p| p.id).collect();
        ids.into_iter().filter_map(|id| self.send_to(now, id, d)).collect()
    }

    fn send_to(&mut self, now: u64, id: u32, d: PolicyDecision) -> Option<Request> {
        let g = self.generation;
        self.next_id += 1;
        let rid = self.next_id;
        let p = self.providers.iter_mut().find(|p| p.id == id)?;
        let mech = p.caps;
        if mech == 0 { return None; }
        let r = Request { provider: id, id: rid, generation: g, mechanisms: mech, values: values(&d, mech) };
        p.pending = Some((r, now + wire::PROVIDER_DEADLINE_MS, 1));
        for (m, _) in wire::MECH_NAMES { if mech & m != 0 { p.state[bit_index(m)] = (MechState::Pending, g); } }
        Some(r)
    }

    /// Requests past their deadline: sent again (same id), or given up on.
    pub fn tick(&mut self, now: u64) -> Vec<Request> {
        let mut out = Vec::new();
        let mut notes = Vec::new();
        for p in self.providers.iter_mut() {
            let Some((r, deadline, tries)) = p.pending else { continue };
            if now < deadline { continue; }
            if tries >= wire::PROVIDER_TRIES {
                p.pending = None;
                p.failures += 1;
                for (m, _) in wire::MECH_NAMES { if r.mechanisms & m != 0 { p.state[bit_index(m)] = (MechState::Failed, r.generation); } }
                p.last_error = Some(format!("no answer to generation {} after {} tries", r.generation, tries));
                notes.push(format!("provider {} '{}' did not answer generation {} ({} tries); its mechanisms failed", p.id, p.name, r.generation, tries));
            } else {
                p.pending = Some((r, now + wire::PROVIDER_DEADLINE_MS, tries + 1));
                out.push(r);
            }
        }
        for n in notes { self.note(now, n); }
        out
    }

    pub fn next_deadline(&self) -> Option<u64> { self.providers.iter().filter_map(|p| p.pending.map(|x| x.1)).min() }

    /// A provider's acknowledgement.
    pub fn ack(&mut self, now: u64, provider: u32, request: u64, generation: u64, result: u64, applied: u64, unsupported: u64, failed: u64, observed: &[u8; wire::NAME]) -> AckOutcome {
        let current = self.generation;
        let Some(p) = self.providers.iter_mut().find(|p| p.id == provider) else { self.refused += 1; return AckOutcome::UnknownProvider };
        let Some((r, _, _)) = p.pending.filter(|(r, _, _)| r.id == request) else { self.refused += 1; return AckOutcome::UnknownRequest };
        if r.generation != generation || generation != current {
            // An answer for a generation that is no longer the current one: not the state of the request in force.
            p.pending = None;
            self.refused += 1;
            return AckOutcome::StaleGeneration;
        }
        let Some(obs) = Observed::decode(observed) else { self.refused += 1; return AckOutcome::BadPayload };
        if result == wire::PROV_BUSY {
            // Too much was asked of it at once: nothing was applied, so the request stays, and goes out again.
            p.pending = Some((r, now + wire::BUSY_RETRY_MS, 0));
            return AckOutcome::Busy;
        }
        p.pending = None;
        p.acks += 1;
        p.last_ack_at = Some(now);
        p.observed = obs;
        for (m, _) in wire::MECH_NAMES {
            if r.mechanisms & m == 0 { continue; }
            let s = if failed & m != 0 { MechState::Failed } else if unsupported & m != 0 { MechState::Unsupported } else if applied & m != 0 { MechState::Applied } else { MechState::Unknown };
            p.state[bit_index(m)] = (s, generation);
        }
        let name = p.name.clone();
        if result != wire::PROV_OK { p.failures += (failed != 0) as u64; p.last_error = Some(String::from(result_text(result))); }
        self.note(now, format!("provider {} '{}' generation {}: {}", provider, name, generation, ack_text(result, applied, unsupported, failed)));
        AckOutcome::Accepted
    }

    /// The state of one mechanism across providers: applied if any provider applied it for the current
    /// generation, else the most telling state among those that claim it; unsupported if none does.
    pub fn mech_state(&self, m: u64) -> MechState {
        let i = bit_index(m);
        let claims: Vec<(MechState, u64)> = self.providers.iter().filter(|p| p.caps & m != 0).map(|p| p.state[i]).collect();
        if claims.is_empty() { return if self.requested.is_some() { MechState::Unsupported } else { MechState::Unknown }; }
        let g = self.generation;
        let cur: Vec<MechState> = claims.iter().filter(|c| c.1 == g).map(|c| c.0).collect();
        for want in [MechState::Applied, MechState::Failed, MechState::Pending, MechState::Unsupported] {
            if cur.contains(&want) { return want; }
        }
        if self.requested.is_some() { MechState::Requested } else { MechState::Unknown }
    }

    /// The observed value from the provider that applied `m`, if any.
    pub fn observed_by(&self, m: u64) -> Option<(&Provider, Observed)> {
        let i = bit_index(m);
        self.providers.iter().find(|p| p.caps & m != 0 && p.state[i] == (MechState::Applied, self.generation)).map(|p| (p, p.observed))
    }

    pub fn requested(&self) -> Option<(PolicyDecision, u64)> { self.requested }
    pub fn pending(&self) -> usize { self.providers.iter().filter(|p| p.pending.is_some()).count() }
}

pub fn mech_list(m: u64) -> String {
    let v: Vec<&str> = wire::MECH_NAMES.iter().filter(|(b, _)| m & b != 0).map(|(_, n)| *n).collect();
    if v.is_empty() { String::from("none") } else { v.join(", ") }
}

pub fn result_text(r: u64) -> &'static str {
    match r {
        wire::PROV_OK => "ok", wire::PROV_PARTIAL => "partly applied", wire::PROV_UNSUPPORTED => "unsupported", wire::PROV_BUSY => "busy",
        wire::PROV_INVALID => "invalid request", wire::PROV_HARDWARE => "hardware failure", wire::PROV_VERIFY => "read-back did not match",
        wire::PROV_STALE => "stale generation", _ => "unknown result",
    }
}

fn ack_text(result: u64, applied: u64, unsupported: u64, failed: u64) -> String {
    let mut s = String::from(result_text(result));
    if applied != 0 { s.push_str(&format!("; applied {}", mech_list(applied))); }
    if unsupported != 0 { s.push_str(&format!("; unsupported {}", mech_list(unsupported))); }
    if failed != 0 { s.push_str(&format!("; failed {}", mech_list(failed))); }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::{resolve, PolicyConfig, PolicyInput};
    use crate::types::PowerSource;

    fn decision(temp: Option<i32>) -> PolicyDecision {
        resolve(&PolicyConfig::default(), PolicyInput { temperature_millicelsius: temp, ..PolicyInput::new(PowerSource::Ac) })
    }

    /// A mock provider: applies the CPU cap in 12.5% steps and reads it back; no display.
    struct Mock { steps: u8, fail: bool }
    impl Mock {
        fn answer(&mut self, o: &mut Orchestrator, now: u64, r: Request) -> AckOutcome {
            let mut obs = Observed::default();
            let (mut applied, mut unsup, mut failed) = (0, 0, 0);
            if r.mechanisms & wire::MECH_CPU_CAP != 0 {
                if self.fail { failed |= wire::MECH_CPU_CAP; } else {
                    let cap = r.values.cpu_cap.unwrap();
                    self.steps = (((100 - cap as u32) * 8 + 50) / 100) as u8;
                    obs.cpu_cap = Some((100 - self.steps as u32 * 125 / 10) as u8);
                    applied |= wire::MECH_CPU_CAP;
                }
            }
            if r.mechanisms & wire::MECH_DISPLAY != 0 { unsup |= wire::MECH_DISPLAY; }
            let res = if failed != 0 { wire::PROV_HARDWARE } else if unsup != 0 { wire::PROV_PARTIAL } else { wire::PROV_OK };
            o.ack(now, r.provider, r.id, r.generation, res, applied, unsup, failed, &obs.encode())
        }
    }

    #[test] fn nothing_is_applied_without_an_acknowledgement() {
        let mut o = Orchestrator::new(1);
        assert_eq!(o.mech_state(wire::MECH_CPU_CAP), MechState::Unknown);
        assert!(o.register(0, 1, "cpu", wire::MECH_CPU_CAP | wire::MECH_DISPLAY, 1, 125).is_empty());
        let reqs = o.decide(10, decision(Some(92_000)));
        assert_eq!(reqs.len(), 1);
        assert_eq!(o.mech_state(wire::MECH_CPU_CAP), MechState::Pending);
        assert_eq!(o.mech_state(wire::MECH_FAN), MechState::Unsupported);
        let mut m = Mock { steps: 0, fail: false };
        assert_eq!(m.answer(&mut o, 20, reqs[0]), AckOutcome::Accepted);
        assert_eq!(o.mech_state(wire::MECH_CPU_CAP), MechState::Applied);
        assert_eq!(o.mech_state(wire::MECH_DISPLAY), MechState::Unsupported);
        assert_eq!(o.observed_by(wire::MECH_CPU_CAP).unwrap().1.cpu_cap, Some(75));
    }
    #[test] fn stale_and_duplicate_acknowledgements_are_refused() {
        let mut o = Orchestrator::new(1);
        o.register(0, 1, "cpu", wire::MECH_CPU_CAP, 1, 125);
        let old = o.decide(10, decision(Some(92_000)))[0];
        let new = o.decide(20, decision(Some(99_000)))[0];
        let mut m = Mock { steps: 0, fail: false };
        assert_eq!(m.answer(&mut o, 30, old), AckOutcome::UnknownRequest);
        assert_eq!(m.answer(&mut o, 31, new), AckOutcome::Accepted);
        assert_eq!(m.answer(&mut o, 32, new), AckOutcome::UnknownRequest);
        assert_eq!(o.ack(33, 9, new.id, new.generation, 0, 0, 0, 0, &[0xFF; wire::NAME]), AckOutcome::UnknownProvider);
        assert_eq!(o.refused, 3);
    }
    #[test] fn a_silent_provider_is_retried_then_failed() {
        let mut o = Orchestrator::new(1);
        o.register(0, 1, "cpu", wire::MECH_CPU_CAP, 1, 125);
        let r = o.decide(0, decision(None))[0];
        let mut t = 0;
        for _ in 1..wire::PROVIDER_TRIES { t += wire::PROVIDER_DEADLINE_MS; assert_eq!(o.tick(t), [r]); }
        t += wire::PROVIDER_DEADLINE_MS;
        assert!(o.tick(t).is_empty());
        assert_eq!(o.mech_state(wire::MECH_CPU_CAP), MechState::Failed);
        assert!(o.history.iter().any(|h| h.contains("did not answer")));
    }
    #[test] fn a_busy_provider_is_asked_again() {
        let mut o = Orchestrator::new(1);
        o.register(0, 1, "cpu", wire::MECH_CPU_CAP, 1, 125);
        let r = o.decide(0, decision(Some(95_000)))[0];
        let mut t = 5;
        for _ in 0..10 {
            assert_eq!(o.ack(t, 1, r.id, r.generation, wire::PROV_BUSY, 0, 0, 0, &Observed::default().encode()), AckOutcome::Busy);
            assert_eq!(o.mech_state(wire::MECH_CPU_CAP), MechState::Pending);
            assert!(o.tick(t + 10).is_empty());
            t += wire::BUSY_RETRY_MS;
            assert_eq!(o.tick(t), [r]);
        }
        assert_eq!(Mock { steps: 0, fail: false }.answer(&mut o, t + 1, r), AckOutcome::Accepted);
        assert_eq!(o.mech_state(wire::MECH_CPU_CAP), MechState::Applied);
    }
    #[test] fn hardware_failure_is_failed_not_applied() {
        let mut o = Orchestrator::new(1);
        o.register(0, 1, "cpu", wire::MECH_CPU_CAP, 1, 125);
        let r = o.decide(0, decision(Some(95_000)))[0];
        Mock { steps: 0, fail: true }.answer(&mut o, 5, r);
        assert_eq!(o.mech_state(wire::MECH_CPU_CAP), MechState::Failed);
        assert!(o.observed_by(wire::MECH_CPU_CAP).is_none());
    }
    #[test] fn a_returning_provider_gets_the_current_generation() {
        let mut o = Orchestrator::new(1);
        o.register(0, 1, "cpu", wire::MECH_CPU_CAP, 1, 125);
        let r = o.decide(0, decision(Some(92_000)))[0];
        o.lost(5, 1);
        assert_eq!(o.mech_state(wire::MECH_CPU_CAP), MechState::Unsupported);
        let again = o.register(6, 1, "cpu", wire::MECH_CPU_CAP, 1, 125);
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].generation, r.generation);
        assert_ne!(again[0].id, r.id);
    }
    #[test] fn restarted_daemon_never_reuses_generations() {
        let a = Orchestrator::new(1_000);
        let b = Orchestrator::new(2_000);
        assert!(b.generation > a.generation + 1_000);
    }
    #[test] fn same_decision_is_not_sent_twice() {
        let mut o = Orchestrator::new(1);
        o.register(0, 1, "cpu", wire::MECH_CPU_CAP, 1, 125);
        assert_eq!(o.decide(0, decision(None)).len(), 1);
        assert!(o.decide(1, decision(None)).is_empty());
    }
}
