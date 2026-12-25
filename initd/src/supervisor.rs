//! Event-driven supervisor core.
//!
//! The supervisor owns no threads and no clock: the caller feeds it
//! [`Event`]s and calls [`Supervisor::tick`] periodically.
//!
//! Failure semantics (the "predictable failure" rules):
//! * A crash puts a unit in `Backoff`; units that `requires` it keep running
//!   (init owns the endpoints, so clients are not dropped by a restart).
//! * Only when the restart budget is exhausted (`Failed`) do hard dependents
//!   get stopped and marked `Blocked`.
//! * `Blocked` units recover automatically when their dependency recovers.
//!
//! Readiness: a `ready = notify` unit sits in `Starting` until it sends
//! [`Event::Ready`]. Dependents wait for that; missing the deadline or dying
//! first counts as a failure under the normal restart policy.
//!
//! Endpoints: [`Event::Connect`] is authorized by capability, queued while the
//! owner is not up (activating it if idle), and granted once it is `Running`.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use crate::calendar::{Calendar, CATCH_UP_S, DAY_S};
use crate::graph::{Graph, GraphError};
use crate::platform::{DenyReason, Event, Pid, Platform};
use crate::policy;
use crate::registry::Registry;
use crate::unit::{Kind, Ready, Unit, EXIT_HEALTH, EXIT_NEVER_READY, EXIT_READY_TIMEOUT, EXIT_SPAWN_FAILED};

/// Clocks go back by no more than this at the end of summer time. A bigger step is another place.
const BACK_S: u64 = 2 * 3600;
/// How long calendar jobs wait for the system to learn its time zone, from its start.
const ZONE_WAIT_MS: u64 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopTarget {
    Stopped,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Waiting for dependencies.
    Inactive,
    /// On-demand unit waiting for its first client.
    Idle,
    /// Spawned; waiting for a readiness notification.
    Starting { pid: Pid, since: u64, deadline: u64 },
    Running { pid: Pid, since: u64 },
    Backoff { until: u64 },
    /// Going away: asked to until `kill_at` (its `[stop]` grace), or already ended (`None`).
    Stopping { pid: Pid, then: StopTarget, kill_at: Option<u64> },
    /// Exited cleanly and will not be restarted.
    Done,
    /// Restart budget exhausted or exited badly with no restart policy.
    Failed,
    /// A hard dependency is broken.
    Blocked,
    /// Stopped by an admin; never auto-started.
    Stopped,
    /// A timed job waiting for its next run.
    Waiting { until: u64 },
}

impl State {
    pub fn name(&self) -> &'static str {
        match self {
            State::Inactive => "inactive",
            State::Idle => "idle",
            State::Starting { .. } => "starting",
            State::Running { .. } => "running",
            State::Backoff { .. } => "backoff",
            State::Stopping { .. } => "stopping",
            State::Done => "done",
            State::Failed => "failed",
            State::Blocked => "blocked",
            State::Stopped => "stopped",
            State::Waiting { .. } => "waiting",
        }
    }
}

impl fmt::Display for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            State::Starting { pid, .. } => write!(f, "starting (pid {})", pid),
            State::Running { pid, .. } => write!(f, "running (pid {})", pid),
            State::Backoff { until } => write!(f, "backoff (until {} ms)", until),
            State::Waiting { until } => write!(f, "waiting (next run at {} ms)", until),
            other => f.write_str(other.name()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Health {
    Healthy,
    /// Sorted names of Failed/Blocked units.
    Degraded(Vec<String>),
}

/// A dependency is satisfied when it is up (or startable on demand); a
/// oneshot only counts once it has exited cleanly. `Starting` never counts.
fn satisfied(kind: Kind, s: State) -> bool {
    match kind {
        Kind::Oneshot => matches!(s, State::Done),
        Kind::Simple => matches!(s, State::Running { .. } | State::Done | State::Idle),
    }
}
/// Ordering-only dependencies wait until the other unit has been evaluated
/// and (if it needs readiness) has finished starting.
fn settled(s: State) -> bool {
    !matches!(s, State::Inactive | State::Starting { .. })
}
fn broken(s: State) -> bool {
    matches!(s, State::Failed | State::Blocked | State::Stopped)
}

/// One end of a unit's process, kept for its crash history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitRecord {
    /// When it ended (monotonic ms).
    pub at: u64,
    /// How long it had run.
    pub ran_ms: u64,
    /// The exit code, or one of the `EXIT_*` codes the supervisor uses for ends it caused or inferred.
    pub code: i32,
}

impl ExitRecord {
    pub fn reason(&self) -> String {
        match self.code {
            0 => String::from("exited cleanly"),
            EXIT_SPAWN_FAILED => String::from("could not be started"),
            EXIT_NEVER_READY => String::from("ended before it reported ready"),
            EXIT_READY_TIMEOUT => String::from("did not report ready in time"),
            EXIT_HEALTH => String::from("missed a health check"),
            c if c < 0 => alloc::format!("crashed or was killed (code {})", c),
            c => alloc::format!("exited with code {}", c),
        }
    }
}

/// Exits kept per unit.
pub const HISTORY_MAX: usize = 8;
/// Saved state entries per unit ([`Supervisor::stash`]), and their sizes.
pub const STASH_MAX: usize = 16;
pub const STASH_KEY_MAX: usize = 32;
pub const STASH_VALUE_MAX: usize = 72;

/// A health check in progress: when the next `ping` is due, and the deadline of an unanswered one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Probe {
    pub next: u64,
    pub waiting: Option<u64>,
    /// When the last `pong` arrived.
    pub last_pong: Option<u64>,
    /// Pings answered since the last start.
    pub answered: u32,
}

pub struct Supervisor {
    units: Vec<Unit>,
    graph: Graph,
    registry: Registry,
    state: Vec<State>,
    failures: Vec<u32>,
    probe: Vec<Option<Probe>>,
    /// Times of the restarts within the unit's loop window.
    restarts_at: Vec<Vec<u64>>,
    looped: Vec<bool>,
    history: Vec<Vec<ExitRecord>>,
    /// (starts, restarts) since init started.
    counts: Vec<(u32, u32)>,
    stash: Vec<Vec<(String, String)>>,
    /// Calendar jobs, in wall-clock seconds: when each runs next (0: not known), and the time up to which its runs
    /// are done (0: none). The second is kept across restarts of the machine for jobs that catch up
    /// ([`Supervisor::marks`]).
    due: Vec<u64>,
    done: Vec<u64>,
    /// The time zone calendar jobs go by, in seconds ahead of UTC, once it is known.
    zone: i64,
    zone_known: bool,
    marks_changed: bool,
    /// Jobs that missed a run and are to make up for it, with the time of that run: said once, then taken.
    missed: Vec<(usize, u64)>,
}

impl Supervisor {
    pub fn new(units: Vec<Unit>) -> Result<Self, GraphError> {
        let graph = Graph::build(&units)?;
        let registry = Registry::new(&units);
        let n = units.len();
        Ok(Supervisor {
            units,
            graph,
            registry,
            state: vec![State::Inactive; n],
            failures: vec![0; n],
            probe: vec![None; n],
            restarts_at: vec![Vec::new(); n],
            looped: vec![false; n],
            history: vec![Vec::new(); n],
            counts: vec![(0, 0); n],
            stash: vec![Vec::new(); n],
            due: vec![0; n],
            done: vec![0; n],
            zone: 0,
            zone_known: false,
            marks_changed: false,
            missed: Vec::new(),
        })
    }

    // ---- calendar jobs ----------------------------------------------------

    /// The time zone the calendar jobs go by, in seconds ahead of UTC.
    pub fn zone(&self) -> i64 { self.zone }

    /// Follows the machine's time zone: a job that waits gets its time in the new one. False while the zone is not
    /// known yet; after a while it is taken as it was, at first UTC.
    fn follow_zone<P: Platform>(&mut self, p: &P) -> bool {
        let Some(zone) = p.zone_s().or((p.now_ms() >= ZONE_WAIT_MS).then_some(self.zone)) else { return self.zone_known };
        if zone != self.zone {
            if let Some(wall) = p.wall_s() {
                // Clocks put back for the winter show an hour twice: a job that ran in it does not run again.
                // One due in the hour that is left out in spring runs when it would have, an hour later by the clock.
                let step = |s: i64| u64::try_from(s).ok().filter(|b| self.zone_known && (1..=BACK_S).contains(b));
                let (back, on) = (step(self.zone - zone), step(zone - self.zone).unwrap_or(0));
                for i in 0..self.units.len() {
                    if let Some(b) = back.filter(|b| self.done[i] != 0 && self.done[i] <= wall && self.done[i] + b > wall) { self.set_done(i, self.done[i] + b); }
                    // A missed run that is made up for stays on its way.
                    if let Some(c) = self.calendar(i).filter(|_| self.due[i] > wall + CATCH_UP_S.max(on)) { self.due[i] = c.next(wall.max(self.done[i]), zone); }
                }
            }
            self.zone = zone;
        }
        self.zone_known = true;
        true
    }

    fn calendar(&self, i: usize) -> Option<Calendar> { self.units[i].timer.and_then(|t| t.calendar) }

    /// The time up to which each job that catches up has had its runs: `<unit> <seconds since 1970>` lines, to be
    /// kept across restarts of the machine. `true` with them if they changed since the last call.
    pub fn marks(&mut self) -> (String, bool) {
        let mut out = String::new();
        for i in 0..self.units.len() {
            if self.done[i] != 0 && self.calendar(i).is_some_and(|c| c.catch_up) { out.push_str(&alloc::format!("{} {}\n", self.units[i].name, self.done[i])); }
        }
        (out, core::mem::take(&mut self.marks_changed))
    }

    /// Takes the marks of the machine's last run. Call before [`Supervisor::boot`].
    pub fn load_marks(&mut self, text: &str) {
        for (name, t) in text.lines().filter_map(|l| l.split_once(' ')) {
            if let (Some(i), Ok(t)) = (self.graph.index_of(name), t.trim().parse()) { if self.calendar(i).is_some_and(|c| c.catch_up) { self.done[i] = t; } }
        }
    }

    /// Missed runs that are made up for, since the last call: the unit and when it should have run.
    pub fn take_missed(&mut self) -> Vec<(usize, u64)> { core::mem::take(&mut self.missed) }

    /// When unit `i` runs next, in wall-clock seconds, if it is a calendar job that waits.
    pub fn due(&self, i: usize) -> Option<u64> { matches!(self.state[i], State::Waiting { .. }).then_some(self.due[i]).filter(|d| *d != 0) }

    fn set_done(&mut self, i: usize, t: u64) {
        self.marks_changed |= self.done[i] != t && self.calendar(i).is_some_and(|c| c.catch_up);
        self.done[i] = t;
    }

    /// Calendar job `i` waits for its next run, or for a while if it missed one.
    fn schedule<P: Platform>(&mut self, i: usize, c: Calendar, p: &P) {
        let now = p.now_ms();
        let Some(wall) = p.wall_s() else {
            // Without a clock: a day from now.
            self.due[i] = 0;
            self.state[i] = State::Waiting { until: now.saturating_add(DAY_S * 1000) };
            return;
        };
        if !self.follow_zone(p) {
            // Nobody knows yet when that is: what looks missed in one zone is still to come in another.
            self.due[i] = 0;
            self.state[i] = State::Waiting { until: ZONE_WAIT_MS };
            return;
        }
        self.forget_future(i, wall);
        let last = c.last(wall, self.zone);
        // Never seen before: nothing was missed.
        if self.done[i] == 0 { self.set_done(i, wall.saturating_sub(1)); }
        self.due[i] = c.next(self.done[i].max(wall.saturating_sub(1)), self.zone);
        if c.catch_up && last > self.done[i] && last < wall {
            self.due[i] = self.due[i].min(wall + CATCH_UP_S);
            self.missed.push((i, last));
        }
        self.state[i] = State::Waiting { until: now.saturating_add(self.due[i].saturating_sub(wall) * 1000) };
    }

    /// Runs noted far in the future were noted by a clock that was wrong; without this the job would wait for it.
    fn forget_future(&mut self, i: usize, wall: u64) { if self.done[i] > wall + BACK_S { self.set_done(i, wall); } }

    /// Whether waiting job `i` runs now. The clock decides for calendar jobs: it may have been set since the job
    /// began to wait, and the machine may have slept.
    fn is_due<P: Platform>(&mut self, i: usize, until: u64, p: &P) -> bool {
        let now = p.now_ms();
        let (Some(c), Some(wall)) = (self.calendar(i), p.wall_s()) else { return now >= until };
        if !self.follow_zone(p) { return false; }
        if self.due[i] == 0 { self.schedule(i, c, p); }
        self.forget_future(i, wall);
        self.due[i] = self.due[i].min(c.next(self.done[i].max(wall.saturating_sub(1)), self.zone));
        if wall >= self.due[i] { return true; }
        // Only when it moved by more than the clock's grain, so that waiting is not a change of state.
        let at = now.saturating_add((self.due[i] - wall) * 1000);
        if at.abs_diff(until) > 2000 { self.state[i] = State::Waiting { until: at }; }
        false
    }

    // ---- inspection -------------------------------------------------------

    pub fn graph(&self) -> &Graph {
        &self.graph
    }
    pub fn units(&self) -> &[Unit] {
        &self.units
    }
    pub fn len(&self) -> usize {
        self.units.len()
    }
    pub fn is_empty(&self) -> bool {
        self.units.is_empty()
    }
    pub fn name(&self, i: usize) -> &str {
        self.graph.name(i)
    }
    pub fn states(&self) -> Vec<State> {
        self.state.clone()
    }
    pub fn state_of(&self, name: &str) -> Option<State> {
        self.graph.index_of(name).map(|i| self.state[i])
    }
    /// The live process id of a unit that is starting or running.
    pub fn pid_of(&self, name: &str) -> Option<Pid> {
        match self.state_of(name)? {
            State::Starting { pid, .. } | State::Running { pid, .. } => Some(pid),
            _ => None,
        }
    }
    /// Earliest time (ms) at which `tick` has something to do: a restart
    /// delay, a readiness deadline or a health check. `None` means sleep until a message.
    pub fn next_wakeup(&self) -> Option<u64> {
        self.state
            .iter()
            .enumerate()
            .filter_map(|(i, s)| match s {
                State::Backoff { until } | State::Waiting { until } => Some(*until),
                State::Starting { deadline, .. } => Some(*deadline),
                State::Stopping { kill_at, .. } => *kill_at,
                State::Running { .. } => self.probe[i].map(|p| p.waiting.unwrap_or(p.next)),
                _ => None,
            })
            .min()
    }
    /// The unit's last exits, oldest first.
    pub fn history(&self, i: usize) -> &[ExitRecord] {
        &self.history[i]
    }
    /// (starts, restarts) since init started.
    pub fn counts(&self, i: usize) -> (u32, u32) {
        self.counts[i]
    }
    /// Whether the unit failed because it restarted too often (restart-loop detection).
    pub fn looped(&self, i: usize) -> bool {
        self.looped[i]
    }
    /// Its health check, while it runs.
    pub fn probe(&self, i: usize) -> Option<Probe> {
        self.probe[i]
    }
    pub fn stash_len(&self, i: usize) -> usize {
        self.stash[i].len()
    }
    /// Index of the unit whose live process is `pid`.
    pub fn unit_of(&self, pid: Pid) -> Option<usize> {
        self.live_index(pid)
    }

    /// Restart-safe state: a running service keeps small key/value entries with init (an empty value deletes
    /// one). They outlive its process, so after a restart it reads them back with [`Supervisor::restore`].
    pub fn stash(&mut self, pid: Pid, key: &str, value: &str) -> Result<(), &'static str> {
        let i = self.live_index(pid).ok_or("not a supervised service")?;
        if key.is_empty() || key.len() > STASH_KEY_MAX || key.contains(' ') {
            return Err("bad key");
        }
        if value.len() > STASH_VALUE_MAX {
            return Err("value too long");
        }
        let st = &mut self.stash[i];
        let at = st.iter().position(|(k, _)| k == key);
        match (at, value.is_empty()) {
            (Some(j), true) => {
                st.remove(j);
            }
            (Some(j), false) => st[j].1 = String::from(value),
            (None, true) => {}
            (None, false) if st.len() >= STASH_MAX => return Err("full"),
            (None, false) => st.push((String::from(key), String::from(value))),
        }
        Ok(())
    }
    /// Every unit's saved state as bytes, at most `max`: per unit with any, its name and its entries, each text after
    /// its length in one byte, an empty key after the last. A unit that does not fit is left out.
    pub fn saved(&self, max: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for (i, st) in self.stash.iter().enumerate().filter(|(_, st)| !st.is_empty()) {
            let mut unit = Vec::new();
            let texts = core::iter::once(self.graph.name(i)).chain(st.iter().flat_map(|(k, v)| [k.as_str(), v.as_str()])).chain([""]);
            for t in texts {
                unit.push(t.len() as u8);
                unit.extend_from_slice(t.as_bytes());
            }
            if self.graph.name(i).len() < 256 && out.len() + unit.len() <= max {
                out.append(&mut unit);
            }
        }
        out
    }
    /// Takes back what [`Supervisor::saved`] wrote, for the units that are still there. How many entries.
    pub fn load_saved(&mut self, mut b: &[u8]) -> usize {
        fn text<'a>(b: &mut &'a [u8]) -> Option<&'a str> {
            let (&n, rest) = b.split_first()?;
            let (t, rest) = rest.split_at_checked(n as usize)?;
            *b = rest;
            core::str::from_utf8(t).ok()
        }
        let mut count = 0;
        while let Some(name) = text(&mut b) {
            let unit = (0..self.len()).find(|&i| self.graph.name(i) == name);
            while let Some(k) = text(&mut b).filter(|k| !k.is_empty()) {
                let Some(v) = text(&mut b) else { return count };
                let Some(st) = unit.map(|i| &mut self.stash[i]) else { continue };
                if st.len() < STASH_MAX && k.len() <= STASH_KEY_MAX && !v.is_empty() && v.len() <= STASH_VALUE_MAX && !st.iter().any(|e| e.0 == k) {
                    st.push((String::from(k), String::from(v)));
                    count += 1;
                }
            }
        }
        count
    }
    /// Entry `n` of the saved state of `pid`'s unit (in the order they were first saved).
    pub fn restore(&self, pid: Pid, n: usize) -> Option<(&str, &str)> {
        let i = self.live_index(pid)?;
        self.stash[i].get(n).map(|(k, v)| (k.as_str(), v.as_str()))
    }
    pub fn health(&self) -> Health {
        let mut bad: Vec<String> = (0..self.len())
            .filter(|&i| matches!(self.state[i], State::Failed | State::Blocked))
            .map(|i| String::from(self.graph.name(i)))
            .collect();
        bad.sort();
        if bad.is_empty() { Health::Healthy } else { Health::Degraded(bad) }
    }

    // ---- driving ----------------------------------------------------------

    /// Start everything whose dependencies allow it.
    pub fn boot<P: Platform>(&mut self, p: &mut P) {
        self.settle(p);
    }

    /// Call periodically to fire due restarts and readiness deadlines.
    pub fn tick<P: Platform>(&mut self, p: &mut P) {
        self.settle(p);
    }

    pub fn handle<P: Platform>(&mut self, ev: Event, p: &mut P) {
        match ev {
            Event::Exited { pid, code } => {
                self.registry.forget_client(pid);
                let now = p.now_ms();
                if let Some(i) = self.live_index(pid) {
                    let (since, never_ready) = match self.state[i] {
                        State::Running { since, .. } => (since, false),
                        State::Starting { since, .. } => (since, true),
                        _ => (now, false),
                    };
                    // Exiting before signalling readiness is a failure even with code 0.
                    let code = if never_ready && code == 0 { EXIT_NEVER_READY } else { code };
                    self.on_exit(i, code, since, now, p);
                } else if let Some(i) = self
                    .state
                    .iter()
                    .position(|s| matches!(s, State::Stopping { pid: q, .. } if *q == pid))
                {
                    if let State::Stopping { then, .. } = self.state[i] {
                        self.state[i] = match then {
                            StopTarget::Stopped => State::Stopped,
                            StopTarget::Blocked => State::Blocked,
                        };
                    }
                }
            }
            Event::Ready { pid } => {
                let starting = self
                    .state
                    .iter()
                    .position(|s| matches!(s, State::Starting { pid: q, .. } if *q == pid));
                if let Some(i) = starting {
                    if let State::Starting { pid, since, .. } = self.state[i] {
                        self.state[i] = State::Running { pid, since };
                        let now = p.now_ms();
                        self.probe[i] = self.units[i].health.map(|h| Probe { next: now.saturating_add(h.interval_ms), ..Probe::default() });
                    }
                }
            }
            Event::Pong { pid } => {
                if let Some(i) = self.live_index(pid) {
                    if let (Some(pr), Some(h)) = (self.probe[i].as_mut(), self.units[i].health) {
                        let now = p.now_ms();
                        pr.waiting = None;
                        pr.last_pong = Some(now);
                        pr.answered += 1;
                        pr.next = now.saturating_add(h.interval_ms);
                    }
                }
            }
            Event::Connect { client, endpoint } => self.connect(client, endpoint, p),
            Event::Activate { endpoint } => {
                if let Some(i) = self.registry.owner_of(&endpoint) {
                    if self.state[i] == State::Idle && !self.dep_broken(i) {
                        self.launch(i, p);
                    }
                }
            }
            Event::Start { name } => {
                if let Some(i) = self.graph.index_of(&name) {
                    // A timed job that is waiting runs now (its schedule continues from this run).
                    if matches!(self.state[i], State::Waiting { .. }) && !self.dep_broken(i) {
                        self.launch(i, p);
                    } else if matches!(
                        self.state[i],
                        State::Stopped | State::Failed | State::Done | State::Blocked
                    ) {
                        self.failures[i] = 0;
                        self.restarts_at[i].clear();
                        self.looped[i] = false;
                        self.state[i] = State::Inactive;
                        // What a job would have run while it was stopped was not missed.
                        if let (Some(_), Some(wall)) = (self.calendar(i), p.wall_s()) { self.set_done(i, wall.saturating_sub(1).max(self.done[i])); }
                    }
                }
            }
            Event::Stop { name } => {
                if let Some(i) = self.graph.index_of(&name) {
                    match self.state[i] {
                        State::Running { pid, .. } => self.stop(i, pid, StopTarget::Stopped, p),
                        // Not serving yet, or asked before: it ends now.
                        State::Starting { pid, .. } | State::Stopping { pid, .. } => {
                            p.kill(pid);
                            self.state[i] = State::Stopping { pid, then: StopTarget::Stopped, kill_at: None };
                        }
                        _ => self.state[i] = State::Stopped,
                    }
                }
            }
        }
        self.settle(p);
    }

    // ---- internals --------------------------------------------------------

    /// Stops a running unit: asks it first if it has a `[stop]` grace.
    fn stop<P: Platform>(&mut self, i: usize, pid: Pid, then: StopTarget, p: &mut P) {
        let kill_at = self.units[i].stop_grace_ms.map(|g| p.now_ms().saturating_add(g));
        if kill_at.is_some() { p.ask_stop(pid) } else { p.kill(pid) }
        self.state[i] = State::Stopping { pid, then, kill_at };
    }

    fn live_index(&self, pid: Pid) -> Option<usize> {
        self.state.iter().position(|s| {
            matches!(s, State::Running { pid: q, .. } | State::Starting { pid: q, .. } if *q == pid)
        })
    }

    fn dep_broken(&self, i: usize) -> bool {
        self.graph.requires(i).iter().any(|&d| broken(self.state[d]))
    }

    fn deps_ready(&self, i: usize) -> bool {
        self.graph.requires(i).iter().all(|&d| satisfied(self.units[d].kind, self.state[d]))
            && self.graph.wants(i).iter().all(|&d| settled(self.state[d]))
            && self.graph.after(i).iter().all(|&d| settled(self.state[d]))
    }

    fn settle<P: Platform>(&mut self, p: &mut P) {
        self.evaluate(p);
        self.pump(p);
    }

    fn evaluate<P: Platform>(&mut self, p: &mut P) {
        let order: Vec<usize> = self.graph.order().to_vec();
        for i in order {
            let dep_broken = self.dep_broken(i);
            let st = self.state[i];
            match st {
                State::Inactive | State::Blocked => {
                    if dep_broken {
                        self.state[i] = State::Blocked;
                    } else if self.deps_ready(i) {
                        self.activate(i, p);
                    } else {
                        self.state[i] = State::Inactive;
                    }
                }
                State::Idle => {
                    if dep_broken {
                        self.state[i] = State::Blocked;
                    }
                }
                State::Starting { pid, since, deadline } => {
                    if dep_broken {
                        p.kill(pid);
                        self.state[i] = State::Stopping { pid, then: StopTarget::Blocked, kill_at: None };
                    } else if p.now_ms() >= deadline {
                        // Never reported ready: kill it and count a failure. The
                        // late Exited event for this pid is ignored (no live match).
                        p.kill(pid);
                        let now = p.now_ms();
                        self.on_exit(i, EXIT_READY_TIMEOUT, since, now, p);
                    }
                }
                State::Running { pid, since } => {
                    if dep_broken {
                        self.stop(i, pid, StopTarget::Blocked, p);
                    } else if let Some(h) = self.units[i].health {
                        let now = p.now_ms();
                        let pr = self.probe[i].get_or_insert(Probe { next: now.saturating_add(h.interval_ms), ..Probe::default() });
                        match pr.waiting {
                            // No answer in time: end it and count a failure, as for a missed readiness deadline.
                            Some(d) if now >= d => {
                                p.kill(pid);
                                self.on_exit(i, EXIT_HEALTH, since, now, p);
                            }
                            Some(_) => {}
                            None if now >= pr.next => {
                                pr.waiting = Some(now.saturating_add(h.timeout_ms));
                                p.ping(pid);
                            }
                            None => {}
                        }
                    }
                }
                State::Backoff { until } => {
                    if dep_broken {
                        self.state[i] = State::Blocked;
                    } else if p.now_ms() >= until {
                        self.relaunch(i, p);
                    }
                }
                State::Waiting { until } => {
                    if dep_broken {
                        self.state[i] = State::Blocked;
                    } else if self.is_due(i, until, p) {
                        self.launch(i, p);
                    }
                }
                State::Stopping { pid, then, kill_at: Some(t) } if p.now_ms() >= t => {
                    p.kill(pid);
                    self.state[i] = State::Stopping { pid, then, kill_at: None };
                }
                State::Stopping { .. } | State::Done | State::Failed | State::Stopped => {}
            }
        }
    }

    /// Serve queued endpoint connections: activate idle owners, grant when the
    /// owner is running, refuse when it is permanently unavailable.
    fn pump<P: Platform>(&mut self, p: &mut P) {
        for i in 0..self.units.len() {
            if self.units[i].endpoints.is_empty()
                || !self.registry.has_pending_for(&self.units[i].endpoints)
            {
                continue;
            }
            if self.state[i] == State::Idle && !self.dep_broken(i) {
                self.launch(i, p);
            }
            match self.state[i] {
                State::Running { pid, .. } => {
                    for r in self.registry.take_for(&self.units[i].endpoints) {
                        p.connect(r.client, &r.endpoint, pid);
                    }
                }
                State::Failed | State::Blocked | State::Stopped | State::Done => {
                    for r in self.registry.take_for(&self.units[i].endpoints) {
                        p.refuse(r.client, &r.endpoint, DenyReason::Unavailable);
                    }
                }
                _ => {}
            }
        }
    }

    fn connect<P: Platform>(&mut self, client: Pid, endpoint: String, p: &mut P) {
        let Some(oi) = self.registry.owner_of(&endpoint) else {
            p.refuse(client, &endpoint, DenyReason::NoSuchEndpoint);
            return;
        };
        let Some(ci) = self.live_index(client) else {
            p.refuse(client, &endpoint, DenyReason::UnknownClient);
            return;
        };
        // Authorize before revealing anything about the owner's state.
        if !Registry::authorize(&self.units[ci], &self.units[oi], &endpoint) {
            p.refuse(client, &endpoint, DenyReason::NotPermitted);
            return;
        }
        if matches!(
            self.state[oi],
            State::Failed | State::Blocked | State::Stopped | State::Done
        ) {
            p.refuse(client, &endpoint, DenyReason::Unavailable);
            return;
        }
        if !self.registry.enqueue(client, &endpoint) {
            p.refuse(client, &endpoint, DenyReason::Busy);
        }
    }

    fn activate<P: Platform>(&mut self, i: usize, p: &mut P) {
        if let Some(c) = self.calendar(i) {
            self.schedule(i, c, p);
        } else if let Some(t) = self.units[i].timer {
            self.state[i] = State::Waiting { until: p.now_ms().saturating_add(t.first_ms) };
        } else if self.units[i].on_demand {
            self.state[i] = State::Idle;
        } else {
            self.launch(i, p);
        }
    }

    /// A restart after a failure: refused once the unit restarted more than `loop_max` times within
    /// `loop_window_ms` (a restart loop), which marks it failed whatever the restart budget says.
    fn relaunch<P: Platform>(&mut self, i: usize, p: &mut P) {
        let now = p.now_ms();
        let r = &self.units[i].restart;
        let (max, window) = (r.loop_max as usize, r.loop_window_ms);
        let at = &mut self.restarts_at[i];
        at.retain(|&t| now.saturating_sub(t) < window);
        if at.len() >= max {
            self.looped[i] = true;
            self.state[i] = State::Failed;
            return;
        }
        at.push(now);
        self.counts[i].1 += 1;
        self.launch(i, p);
    }

    fn launch<P: Platform>(&mut self, i: usize, p: &mut P) {
        let now = p.now_ms();
        self.probe[i] = None;
        // A run counts from its start, for every time that has passed.
        if let (Some(_), Some(wall)) = (self.calendar(i), p.wall_s()) { self.set_done(i, wall.max(self.done[i])); }
        match p.spawn(&self.units[i]) {
            Ok(pid) => {
                self.counts[i].0 += 1;
                self.state[i] = if self.units[i].ready == Ready::Notify {
                    let deadline = now.saturating_add(self.units[i].ready_timeout_ms);
                    State::Starting { pid, since: now, deadline }
                } else {
                    self.probe[i] = self.units[i].health.map(|h| Probe { next: now.saturating_add(h.interval_ms), ..Probe::default() });
                    State::Running { pid, since: now }
                };
            }
            Err(_) => self.on_exit(i, EXIT_SPAWN_FAILED, now, now, p),
        }
    }

    fn on_exit<P: Platform>(&mut self, i: usize, code: i32, since: u64, now: u64, p: &P) {
        self.probe[i] = None;
        let h = &mut self.history[i];
        if h.len() >= HISTORY_MAX {
            h.remove(0);
        }
        h.push(ExitRecord { at: now, ran_ms: now.saturating_sub(since), code });
        let u = &self.units[i];
        // A timed job waits for its next run whatever this one returned (failures are in the log); a run that
        // took longer than the period starts the next at once, never two together.
        if let Some(c) = u.timer.and_then(|t| t.calendar) {
            if code == 0 { self.failures[i] = 0; } else { self.failures[i] += 1; }
            self.schedule(i, c, p);
            return;
        }
        if let Some(t) = u.timer.filter(|t| t.every_ms > 0) {
            if code == 0 { self.failures[i] = 0; } else { self.failures[i] += 1; }
            self.state[i] = State::Waiting { until: since.saturating_add(t.every_ms).max(now) };
            return;
        }
        if code == 0 && (u.on_demand || u.kind == Kind::Oneshot) {
            self.failures[i] = 0;
            self.state[i] = if u.on_demand { State::Idle } else { State::Done };
            return;
        }
        let r = &u.restart;
        if !policy::should_restart(r.policy, code) {
            self.state[i] = if code == 0 { State::Done } else { State::Failed };
            return;
        }
        if now.saturating_sub(since) >= r.stable_ms {
            self.failures[i] = 0;
        }
        self.failures[i] += 1;
        self.state[i] = match policy::next_delay(r, self.failures[i]) {
            Some(d) => State::Backoff { until: now + d },
            None => State::Failed,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{DenyReason, SpawnError};
    use crate::unit::{Backoff, Ready, RestartPolicy};

    struct Mock {
        next_pid: u64,
        now: u64,
        spawned: Vec<String>,
        killed: Vec<u64>,
        granted: Vec<(Pid, String, Pid)>,
        refused: Vec<(Pid, String, DenyReason)>,
        pinged: Vec<Pid>,
        asked: Vec<Pid>,
        /// Wall-clock seconds at `now` = 0, if the mock has a clock.
        wall: Option<u64>,
        /// Its time zone, `None` while it is not known.
        zone: Option<i64>,
    }
    impl Mock {
        fn new() -> Self {
            Mock {
                next_pid: 1,
                now: 0,
                spawned: Vec::new(),
                killed: Vec::new(),
                granted: Vec::new(),
                refused: Vec::new(),
                pinged: Vec::new(),
                asked: Vec::new(),
                wall: None,
                zone: Some(0),
            }
        }
    }
    impl Platform for Mock {
        fn spawn(&mut self, u: &Unit) -> Result<Pid, SpawnError> {
            self.spawned.push(u.name.clone());
            self.next_pid += 1;
            Ok(self.next_pid - 1)
        }
        fn kill(&mut self, pid: Pid) {
            self.killed.push(pid);
        }
        fn now_ms(&self) -> u64 {
            self.now
        }
        fn wall_s(&self) -> Option<u64> {
            self.wall.map(|w| w + self.now / 1000)
        }
        fn zone_s(&self) -> Option<i64> {
            self.zone
        }
        fn connect(&mut self, client: Pid, endpoint: &str, owner: Pid) {
            self.granted.push((client, endpoint.to_string(), owner));
        }
        fn refuse(&mut self, client: Pid, endpoint: &str, reason: DenyReason) {
            self.refused.push((client, endpoint.to_string(), reason));
        }
        fn ping(&mut self, pid: Pid) {
            self.pinged.push(pid);
        }
        fn ask_stop(&mut self, pid: Pid) {
            self.asked.push(pid);
        }
    }

    fn unit(name: &str, req: &[&str]) -> Unit {
        let mut u = Unit::new(name, "/bin/x");
        u.requires = req.iter().map(|s| s.to_string()).collect();
        u
    }
    fn pid_of(s: &Supervisor, name: &str) -> u64 {
        match s.state_of(name).unwrap() {
            State::Running { pid, .. } => pid,
            other => panic!("{} not running: {:?}", name, other),
        }
    }

    #[test]
    fn oneshot_gates_dependents() {
        let mut dev = unit("devmgr", &[]);
        dev.kind = Kind::Oneshot;
        let mut net = unit("netd", &["devmgr"]);
        net.after = vec!["logd".into()];
        let mut s = Supervisor::new(vec![net, unit("logd", &[]), dev]).unwrap();
        let mut m = Mock::new();
        s.boot(&mut m);
        assert_eq!(m.spawned, ["devmgr", "logd"]);
        assert_eq!(s.state_of("netd"), Some(State::Inactive));

        let p = pid_of(&s, "devmgr");
        s.handle(Event::Exited { pid: p, code: 0 }, &mut m);
        assert_eq!(s.state_of("devmgr"), Some(State::Done));
        assert_eq!(m.spawned, ["devmgr", "logd", "netd"]);
        assert_eq!(s.health(), Health::Healthy);
    }

    #[test]
    fn backoff_then_failed_then_cascade_and_recovery() {
        let mut flaky = unit("flaky", &[]);
        flaky.restart.max = 2;
        flaky.restart.base_ms = 100;
        flaky.restart.backoff = Backoff::Fixed;
        let mut s = Supervisor::new(vec![flaky, unit("app", &["flaky"])]).unwrap();
        let mut m = Mock::new();
        s.boot(&mut m);
        let app_pid = pid_of(&s, "app");

        // Crash 1: dependents keep running while flaky is merely restarting.
        let p = pid_of(&s, "flaky");
        s.handle(Event::Exited { pid: p, code: 1 }, &mut m);
        assert_eq!(s.state_of("flaky"), Some(State::Backoff { until: 100 }));
        assert_eq!(pid_of(&s, "app"), app_pid);

        m.now = 50;
        s.tick(&mut m);
        assert_eq!(m.spawned.iter().filter(|n| *n == "flaky").count(), 1);

        m.now = 100;
        s.tick(&mut m);
        assert_eq!(m.spawned.iter().filter(|n| *n == "flaky").count(), 2);

        let p = pid_of(&s, "flaky");
        s.handle(Event::Exited { pid: p, code: 1 }, &mut m);
        m.now = 200;
        s.tick(&mut m);
        let p = pid_of(&s, "flaky");

        // Crash 3 exceeds max=2: Failed, and app is stopped then Blocked.
        s.handle(Event::Exited { pid: p, code: 1 }, &mut m);
        assert_eq!(s.state_of("flaky"), Some(State::Failed));
        assert_eq!(m.killed, [app_pid]);
        assert!(matches!(s.state_of("app"), Some(State::Stopping { .. })));
        s.handle(Event::Exited { pid: app_pid, code: -1 }, &mut m);
        assert_eq!(s.state_of("app"), Some(State::Blocked));
        assert_eq!(s.health(), Health::Degraded(vec!["app".into(), "flaky".into()]));

        // Admin restarts flaky; app recovers on its own.
        s.handle(Event::Start { name: "flaky".into() }, &mut m);
        assert!(matches!(s.state_of("flaky"), Some(State::Running { .. })));
        assert!(matches!(s.state_of("app"), Some(State::Running { .. })));
        assert_eq!(s.health(), Health::Healthy);
    }

    #[test]
    fn on_demand_activation_cycle() {
        let mut u = unit("printd", &[]);
        u.on_demand = true;
        u.endpoints = vec!["print.socket".into()];
        let mut s = Supervisor::new(vec![u]).unwrap();
        let mut m = Mock::new();
        s.boot(&mut m);
        assert_eq!(s.state_of("printd"), Some(State::Idle));
        assert!(m.spawned.is_empty());

        s.handle(Event::Activate { endpoint: "nope".into() }, &mut m);
        assert!(m.spawned.is_empty());
        s.handle(Event::Activate { endpoint: "print.socket".into() }, &mut m);
        let p = pid_of(&s, "printd");
        s.handle(Event::Exited { pid: p, code: 0 }, &mut m);
        assert_eq!(s.state_of("printd"), Some(State::Idle));
    }

    #[test]
    fn stable_uptime_resets_failure_budget() {
        let mut u = unit("svc", &[]);
        u.restart.max = 1;
        u.restart.base_ms = 10;
        u.restart.stable_ms = 1000;
        u.restart.backoff = Backoff::Fixed;
        let mut s = Supervisor::new(vec![u]).unwrap();
        let mut m = Mock::new();
        s.boot(&mut m);
        for round in 1..=3u64 {
            m.now = round * 2000;
            let p = pid_of(&s, "svc");
            s.handle(Event::Exited { pid: p, code: 1 }, &mut m);
            assert!(matches!(s.state_of("svc"), Some(State::Backoff { .. })), "round {}", round);
            m.now += 10;
            s.tick(&mut m);
        }
    }

    #[test]
    fn never_policy_fails_on_bad_exit_and_stop_is_sticky() {
        let mut u = unit("once", &[]);
        u.restart.policy = RestartPolicy::Never;
        let mut s = Supervisor::new(vec![u, unit("other", &[])]).unwrap();
        let mut m = Mock::new();
        s.boot(&mut m);
        let p = pid_of(&s, "once");
        s.handle(Event::Exited { pid: p, code: 3 }, &mut m);
        assert_eq!(s.state_of("once"), Some(State::Failed));

        let p = pid_of(&s, "other");
        s.handle(Event::Stop { name: "other".into() }, &mut m);
        s.handle(Event::Exited { pid: p, code: -1 }, &mut m);
        assert_eq!(s.state_of("other"), Some(State::Stopped));
        m.now = 10_000;
        s.tick(&mut m);
        assert_eq!(s.state_of("other"), Some(State::Stopped));
    }

    fn notify(name: &str, req: &[&str]) -> Unit {
        let mut u = unit(name, req);
        u.ready = Ready::Notify;
        u.ready_timeout_ms = 300;
        u
    }

    fn served(name: &str, ep: &str, on_demand: bool) -> Unit {
        let mut u = unit(name, &[]);
        u.endpoints = vec![ep.to_string()];
        u.on_demand = on_demand;
        u
    }

    #[test]
    fn readiness_gates_dependents() {
        let mut s = Supervisor::new(vec![notify("db", &[]), unit("app", &["db"])]).unwrap();
        let mut m = Mock::new();
        s.boot(&mut m);
        assert_eq!(m.spawned, ["db"]);
        assert!(matches!(s.state_of("db"), Some(State::Starting { .. })));
        assert_eq!(s.state_of("app"), Some(State::Inactive));

        let p = s.pid_of("db").unwrap();
        s.handle(Event::Ready { pid: p }, &mut m);
        assert!(matches!(s.state_of("db"), Some(State::Running { .. })));
        assert_eq!(m.spawned, ["db", "app"]);
        // A duplicate or stale Ready is harmless.
        s.handle(Event::Ready { pid: p }, &mut m);
        s.handle(Event::Ready { pid: 9999 }, &mut m);
        assert_eq!(m.spawned, ["db", "app"]);
    }

    fn at(c: Calendar) -> Option<crate::unit::Timer> { Some(crate::unit::Timer { first_ms: 0, every_ms: 0, calendar: Some(c) }) }
    /// One calendar job, booted on a machine whose clock shows `wall`, with the marks of its last run.
    fn job(c: Calendar, wall: u64, marks: &str) -> (Supervisor, Mock) {
        let mut job = unit("job", &[]);
        job.kind = Kind::Oneshot;
        job.timer = at(c);
        let mut s = Supervisor::new(vec![job]).unwrap();
        s.load_marks(marks);
        let mut m = Mock::new();
        m.wall = Some(wall);
        s.boot(&mut m);
        (s, m)
    }
    const NOON: u64 = 20_812 * DAY_S + DAY_S / 2;

    #[test]
    fn a_missed_run_is_made_up_for_once() {
        let c = Calendar { at: 3 * 3600, catch_up: true, ..Calendar::default() };
        // Seen for the first time: nothing was missed, and that is noted.
        let (mut s, m) = job(c, NOON, "");
        assert!(m.spawned.is_empty());
        assert_eq!(s.due(0), Some(NOON + 15 * 3600));
        assert!(s.take_missed().is_empty());
        let (marks, changed) = s.marks();
        assert_eq!((marks.as_str(), changed), (alloc::format!("job {}\n", NOON - 1).as_str(), true));
        assert!(!s.marks().1);
        // On again five days later: the run comes after a while, once, and the next at its usual time.
        let later = NOON + 5 * DAY_S;
        let (mut s, mut m) = job(c, later, &marks);
        assert_eq!(s.take_missed(), [(0, later - 9 * 3600)]);
        assert_eq!(s.state_of("job"), Some(State::Waiting { until: CATCH_UP_S * 1000 }));
        m.now = CATCH_UP_S * 1000;
        s.tick(&mut m);
        let (marks, changed) = s.marks();
        assert_eq!((marks.as_str(), changed), (alloc::format!("job {}\n", later + CATCH_UP_S).as_str(), true), "noted as it starts");
        let pid = s.pid_of("job").unwrap();
        s.handle(Event::Exited { pid, code: 1 }, &mut m);
        assert_eq!(s.due(0), Some(later + 15 * 3600));
        // Off again for an hour: nothing was missed. Without `catch_up`, or without marks that make sense: nothing either.
        for (c, marks) in [(c, marks.as_str()), (Calendar { catch_up: false, ..c }, "job 1"), (c, "job x"), (c, "job"), (c, "other 1")] {
            let (mut s, _) = job(c, later + 3600, marks);
            assert!(s.take_missed().is_empty(), "{marks}");
            assert_eq!(s.due(0), Some(later + 15 * 3600));
        }
    }

    #[test]
    fn a_run_that_takes_past_the_next_is_followed_by_one() {
        for catch_up in [true, false] {
            let (mut s, mut m) = job(Calendar { at: 43_200, catch_up, ..Calendar::default() }, NOON, "");
            s.tick(&mut m);
            let pid = s.pid_of("job").expect("due as the machine starts");
            m.now = 30 * 3600 * 1000;
            s.handle(Event::Exited { pid, code: 0 }, &mut m);
            let end = NOON + 30 * 3600;
            assert_eq!(s.due(0), Some(if catch_up { end + CATCH_UP_S } else { NOON + 2 * DAY_S }));
        }
    }

    #[test]
    fn the_clock_may_change_while_a_job_waits() {
        let (mut s, mut m) = job(Calendar { at: 13 * 3600, days: 1 << 4, ..Calendar::default() }, NOON, "");
        assert_eq!(s.state_of("job"), Some(State::Waiting { until: 3_600_000 }));
        // The clock's own grain is no change.
        m.now = 999;
        s.tick(&mut m);
        assert_eq!(s.state_of("job"), Some(State::Waiting { until: 3_600_000 }));
        // Set half an hour forward, then to a day before.
        m.wall = Some(NOON + 1800);
        s.tick(&mut m);
        assert_eq!(s.state_of("job"), Some(State::Waiting { until: 1_800_999 }));
        m.wall = Some(NOON - DAY_S);
        s.tick(&mut m);
        assert_eq!(s.due(0), Some(NOON + 3600));
        // Past the time, as after a sleep: it runs, once, also when the clock is then put back a little.
        m.wall = Some(NOON + 3700);
        s.tick(&mut m);
        let pid = s.pid_of("job").unwrap();
        m.wall = Some(NOON + 3500);
        s.handle(Event::Exited { pid, code: 0 }, &mut m);
        assert_eq!(s.due(0), Some(NOON + 3600 + 7 * DAY_S));
        // Put back by years: the clock was wrong before, so the job does not wait for the time it had.
        m.wall = Some(NOON - 1000 * DAY_S);
        s.tick(&mut m);
        assert!(s.due(0).unwrap() <= NOON - 993 * DAY_S);
    }

    #[test]
    fn a_job_goes_by_the_clock_on_the_wall() {
        // 03:00 every day, on a machine that is 5 hours behind UTC and learns that a while after it starts.
        let c = Calendar { at: 3 * 3600, catch_up: true, ..Calendar::default() };
        let mut u = unit("job", &[]);
        u.kind = Kind::Oneshot;
        u.timer = at(c);
        let mut s = Supervisor::new(vec![u.clone()]).unwrap();
        // It ran yesterday at 03:00 there, and 04:00 UTC, when the machine starts, is 23:00: nothing was missed.
        let night = NOON - 8 * 3600;
        s.load_marks(&alloc::format!("job {}", NOON - 28 * 3600));
        let mut m = Mock { wall: Some(night), zone: None, ..Mock::new() };
        s.boot(&mut m);
        assert_eq!((s.state_of("job"), s.due(0)), (Some(State::Waiting { until: 60_000 }), None));
        m.now = 5000;
        s.tick(&mut m);
        assert_eq!(s.due(0), None);
        m.zone = Some(-5 * 3600);
        m.now = 8000;
        s.tick(&mut m);
        assert!(s.take_missed().is_empty());
        assert_eq!((s.due(0), s.zone()), (Some(NOON - 4 * 3600), -5 * 3600));
        assert_eq!(s.state_of("job"), Some(State::Waiting { until: 4 * 3600 * 1000 }));
        // The person flies east: 03:00 there has been, so the next is tomorrow's.
        m.zone = Some(2 * 3600);
        s.tick(&mut m);
        assert_eq!(s.due(0), Some(NOON + 13 * 3600));
        assert!(s.take_missed().is_empty() && m.spawned.is_empty());
        // And back: tonight's again.
        m.zone = Some(-5 * 3600);
        s.tick(&mut m);
        assert_eq!(s.due(0), Some(NOON - 4 * 3600));
        // A run that is made up for does not wait for the new zone's day.
        let mut s = Supervisor::new(vec![u.clone()]).unwrap();
        s.load_marks(&alloc::format!("job {}", NOON - 10 * DAY_S));
        let mut m = Mock { wall: Some(NOON), ..Mock::new() };
        s.boot(&mut m);
        m.zone = Some(3600);
        s.tick(&mut m);
        assert_eq!((s.due(0), s.take_missed().len()), (Some(NOON + CATCH_UP_S), 1));
        // Nobody ever says: UTC, after a minute.
        let mut s = Supervisor::new(vec![u]).unwrap();
        let mut m = Mock { wall: Some(NOON), zone: None, ..Mock::new() };
        s.boot(&mut m);
        m.now = 60_000;
        s.tick(&mut m);
        assert_eq!(s.due(0), Some(NOON + 15 * 3600));
    }

    #[test]
    fn a_job_in_the_hour_that_comes_twice_runs_once() {
        // 02:30 every day; at 03:00 summer time the clocks go back to 02:00.
        let u = {
            let mut u = unit("job", &[]);
            u.kind = Kind::Oneshot;
            u.timer = at(Calendar { at: 9000, catch_up: true, ..Calendar::default() });
            u
        };
        // It ran at 02:30 summer time, half an hour before.
        let ran = NOON - 12 * 3600 + 1800;
        let mut s = Supervisor::new(vec![u.clone()]).unwrap();
        s.load_marks(&alloc::format!("job {}", ran));
        let mut m = Mock { wall: Some(ran + 1700), zone: Some(7200), ..Mock::new() };
        s.boot(&mut m);
        assert_eq!(s.due(0), Some(ran + DAY_S));
        m.wall = Some(ran + 1800);
        m.zone = Some(3600);
        s.tick(&mut m);
        assert_eq!(s.due(0), Some(ran + DAY_S + 3600));
        // Nor after a restart of the machine: it was not missed.
        let (marks, changed) = s.marks();
        assert!(changed);
        let mut s = Supervisor::new(vec![u]).unwrap();
        s.load_marks(&marks);
        m.wall = Some(ran + 5 * 3600);
        s.boot(&mut m);
        assert!(s.take_missed().is_empty());
        assert_eq!(s.due(0), Some(ran + DAY_S + 3600));
    }

    #[test]
    fn a_job_in_the_hour_that_is_left_out_runs() {
        // 02:30 every day; at 02:00 winter time the clocks go on to 03:00.
        let mut u = unit("job", &[]);
        u.kind = Kind::Oneshot;
        u.timer = at(Calendar { at: 9000, ..Calendar::default() });
        let mut s = Supervisor::new(vec![u]).unwrap();
        let change = NOON - 11 * 3600;
        let mut m = Mock { wall: Some(change - 60), zone: Some(3600), ..Mock::new() };
        s.boot(&mut m);
        assert_eq!(s.due(0), Some(change + 1800));
        m.wall = Some(change);
        m.zone = Some(7200);
        s.tick(&mut m);
        assert_eq!(s.due(0), Some(change + 1800));
        m.wall = Some(change + 1800);
        m.now = 1860 * 1000;
        s.tick(&mut m);
        let pid = s.pid_of("job").unwrap();
        s.handle(Event::Exited { pid, code: 0 }, &mut m);
        assert_eq!(s.due(0), Some(change - 1800 + DAY_S));
    }

    #[test]
    fn a_stopped_job_misses_nothing() {
        let (mut s, mut m) = job(Calendar { at: 13 * 3600, catch_up: true, ..Calendar::default() }, NOON, "");
        s.handle(Event::Stop { name: "job".into() }, &mut m);
        assert_eq!(s.due(0), None);
        m.now = 3 * DAY_S * 1000;
        s.handle(Event::Start { name: "job".into() }, &mut m);
        assert!(s.take_missed().is_empty());
        assert_eq!(s.due(0), Some(NOON + 3600 + 3 * DAY_S));
    }

    #[test]
    fn calendar_job_runs_daily_at_its_time() {
        let mut job = unit("nightly", &[]);
        job.kind = Kind::Oneshot;
        job.timer = at(Calendar { at: 2 * 3600, ..Calendar::default() });
        let mut s = Supervisor::new(vec![job]).unwrap();
        let mut m = Mock::new();
        // 01:59:00 on some day: the first run is a minute away.
        m.wall = Some(20_000 * 86_400 + 3600 + 59 * 60);
        s.boot(&mut m);
        assert_eq!(s.state_of("nightly"), Some(State::Waiting { until: 60_000 }));
        m.now = 60_000;
        s.tick(&mut m);
        let pid = s.pid_of("nightly").unwrap();
        // It ends a second later: the next run is the same time tomorrow.
        m.now = 61_000;
        s.handle(Event::Exited { pid, code: 0 }, &mut m);
        assert_eq!(s.state_of("nightly"), Some(State::Waiting { until: 60_000 + 86_400_000 }));
        // Without a wall clock it runs a day after it may first run.
        let mut job = unit("blind", &[]);
        job.kind = Kind::Oneshot;
        job.timer = at(Calendar::default());
        let mut s = Supervisor::new(vec![job]).unwrap();
        let mut m = Mock::new();
        m.now = 5;
        s.boot(&mut m);
        assert_eq!(s.state_of("blind"), Some(State::Waiting { until: 5 + 86_400_000 }));
    }

    #[test]
    fn timed_job_runs_on_schedule_and_on_request() {
        let mut job = unit("tick", &[]);
        job.kind = Kind::Oneshot;
        job.timer = Some(crate::unit::Timer { first_ms: 1000, every_ms: 5000, calendar: None });
        let mut s = Supervisor::new(vec![job]).unwrap();
        let mut m = Mock::new();
        s.boot(&mut m);
        assert_eq!(s.state_of("tick"), Some(State::Waiting { until: 1000 }));
        assert_eq!(s.next_wakeup(), Some(1000));
        m.now = 999;
        s.tick(&mut m);
        assert!(m.spawned.is_empty());
        m.now = 1000;
        s.tick(&mut m);
        let first = s.pid_of("tick").unwrap();
        // Still running when the next run falls due: not started twice.
        m.now = 7000;
        s.tick(&mut m);
        assert_eq!(m.spawned.len(), 1);
        // The overdue run starts at once after the long one ends.
        s.handle(Event::Exited { pid: first, code: 0 }, &mut m);
        assert_eq!(m.spawned.len(), 2);
        let second = s.pid_of("tick").unwrap();
        // A failed run keeps the schedule: next one period after it started.
        m.now = 7100;
        s.handle(Event::Exited { pid: second, code: 3 }, &mut m);
        assert_eq!(s.state_of("tick"), Some(State::Waiting { until: 12_000 }));
        assert_eq!(s.health(), Health::Healthy);
        // `start` runs a waiting job now; `stop` ends the schedule.
        s.handle(Event::Start { name: "tick".into() }, &mut m);
        assert_eq!(m.spawned.len(), 3);
        let third = s.pid_of("tick").unwrap();
        s.handle(Event::Exited { pid: third, code: 0 }, &mut m);
        assert_eq!(s.state_of("tick"), Some(State::Waiting { until: 12_100 }));
        s.handle(Event::Stop { name: "tick".into() }, &mut m);
        assert_eq!(s.state_of("tick"), Some(State::Stopped));
        m.now = 20_000;
        s.tick(&mut m);
        assert_eq!(m.spawned.len(), 3);
    }

    #[test]
    fn missed_readiness_deadline_is_a_failure() {
        let mut db = notify("db", &[]);
        db.restart.max = 1;
        db.restart.base_ms = 50;
        db.restart.backoff = Backoff::Fixed;
        let mut s = Supervisor::new(vec![db, unit("app", &["db"])]).unwrap();
        let mut m = Mock::new();
        s.boot(&mut m);
        let first = s.pid_of("db").unwrap();

        m.now = 299;
        s.tick(&mut m);
        assert!(matches!(s.state_of("db"), Some(State::Starting { .. })));
        m.now = 300;
        s.tick(&mut m);
        assert_eq!(m.killed, [first]);
        assert_eq!(s.state_of("db"), Some(State::Backoff { until: 350 }));
        // The late exit of the killed process must not disturb anything.
        s.handle(Event::Exited { pid: first, code: -1 }, &mut m);
        assert_eq!(s.state_of("db"), Some(State::Backoff { until: 350 }));
        assert_eq!(s.state_of("app"), Some(State::Inactive));

        m.now = 350;
        s.tick(&mut m);
        let second = s.pid_of("db").unwrap();
        m.now = 650;
        s.tick(&mut m);
        assert_eq!(m.killed, [first, second]);
        assert_eq!(s.state_of("db"), Some(State::Failed));
        assert_eq!(s.state_of("app"), Some(State::Blocked));
    }

    #[test]
    fn exiting_before_ready_is_a_failure_even_with_code_zero() {
        let mut s = Supervisor::new(vec![notify("db", &[])]).unwrap();
        let mut m = Mock::new();
        s.boot(&mut m);
        let p = s.pid_of("db").unwrap();
        s.handle(Event::Exited { pid: p, code: 0 }, &mut m);
        assert!(matches!(s.state_of("db"), Some(State::Backoff { .. })));
    }

    #[test]
    fn connect_is_authorized_and_activates_idle_owner() {
        let mut client = unit("client", &[]);
        client.caps = vec!["ipc:print.socket".into()];
        let mut s = Supervisor::new(vec![
            served("printd", "print.socket", true),
            client,
            unit("intruder", &[]),
        ])
        .unwrap();
        let mut m = Mock::new();
        s.boot(&mut m);
        let c = s.pid_of("client").unwrap();
        let bad = s.pid_of("intruder").unwrap();

        s.handle(Event::Connect { client: bad, endpoint: "print.socket".into() }, &mut m);
        s.handle(Event::Connect { client: 4242, endpoint: "print.socket".into() }, &mut m);
        s.handle(Event::Connect { client: c, endpoint: "nope".into() }, &mut m);
        assert_eq!(
            m.refused,
            [
                (bad, "print.socket".to_string(), DenyReason::NotPermitted),
                (4242, "print.socket".to_string(), DenyReason::UnknownClient),
                (c, "nope".to_string(), DenyReason::NoSuchEndpoint),
            ]
        );
        assert_eq!(s.state_of("printd"), Some(State::Idle));

        s.handle(Event::Connect { client: c, endpoint: "print.socket".into() }, &mut m);
        let owner = s.pid_of("printd").unwrap();
        assert_eq!(m.granted, [(c, "print.socket".to_string(), owner)]);
    }

    #[test]
    fn connect_waits_for_readiness_then_is_granted() {
        let mut owner = served("printd", "print.socket", true);
        owner.ready = Ready::Notify;
        let mut client = unit("client", &[]);
        client.caps = vec!["ipc:printd".into()];
        let mut s = Supervisor::new(vec![owner, client]).unwrap();
        let mut m = Mock::new();
        s.boot(&mut m);
        let c = s.pid_of("client").unwrap();

        s.handle(Event::Connect { client: c, endpoint: "print.socket".into() }, &mut m);
        assert!(matches!(s.state_of("printd"), Some(State::Starting { .. })));
        assert!(m.granted.is_empty());

        let p = s.pid_of("printd").unwrap();
        s.handle(Event::Ready { pid: p }, &mut m);
        assert_eq!(m.granted, [(c, "print.socket".to_string(), p)]);
    }

    #[test]
    fn queued_connection_survives_a_restart_and_dies_with_failure() {
        let mut owner = served("netd", "net.socket", false);
        owner.restart.max = 1;
        owner.restart.base_ms = 100;
        owner.restart.backoff = Backoff::Fixed;
        let mut client = unit("client", &[]);
        client.caps = vec!["ipc:net.socket".into()];
        let mut s = Supervisor::new(vec![owner, client]).unwrap();
        let mut m = Mock::new();
        s.boot(&mut m);
        let c = s.pid_of("client").unwrap();

        // Owner crashes; the client's request waits in init instead of failing.
        let p1 = s.pid_of("netd").unwrap();
        s.handle(Event::Exited { pid: p1, code: 1 }, &mut m);
        s.handle(Event::Connect { client: c, endpoint: "net.socket".into() }, &mut m);
        assert!(m.granted.is_empty() && m.refused.is_empty());
        m.now = 100;
        s.tick(&mut m);
        let p2 = s.pid_of("netd").unwrap();
        assert_eq!(m.granted, [(c, "net.socket".to_string(), p2)]);

        // Next crash exhausts the budget: new requests are refused outright.
        s.handle(Event::Exited { pid: p2, code: 1 }, &mut m);
        assert_eq!(s.state_of("netd"), Some(State::Failed));
        s.handle(Event::Connect { client: c, endpoint: "net.socket".into() }, &mut m);
        assert_eq!(m.refused, [(c, "net.socket".to_string(), DenyReason::Unavailable)]);
    }

    #[test]
    fn pending_requests_are_refused_when_owner_fails_and_dropped_when_client_dies() {
        let mut owner = served("netd", "net.socket", false);
        owner.restart.max = 0;
        let mut a = unit("a", &[]);
        a.caps = vec!["ipc:net.socket".into()];
        let mut b = unit("b", &[]);
        b.caps = vec!["ipc:net.socket".into()];
        let mut s = Supervisor::new(vec![owner, a, b]).unwrap();
        let mut m = Mock::new();
        s.boot(&mut m);
        let (pa, pb) = (s.pid_of("a").unwrap(), s.pid_of("b").unwrap());

        let p1 = s.pid_of("netd").unwrap();
        s.handle(Event::Exited { pid: p1, code: 1 }, &mut m); // max=0 -> Failed at once
        assert_eq!(s.state_of("netd"), Some(State::Failed));

        // Queue while owner is mid-restart in a fresh supervisor.
        let mut owner = served("netd", "net.socket", false);
        owner.restart.base_ms = 1000;
        let mut a = unit("a", &[]);
        a.caps = vec!["ipc:net.socket".into()];
        let mut b = unit("b", &[]);
        b.caps = vec!["ipc:net.socket".into()];
        let mut s = Supervisor::new(vec![owner, a, b]).unwrap();
        let mut m = Mock::new();
        s.boot(&mut m);
        let (pa2, pb2) = (s.pid_of("a").unwrap(), s.pid_of("b").unwrap());
        let _ = (pa, pb);
        let p = s.pid_of("netd").unwrap();
        s.handle(Event::Exited { pid: p, code: 1 }, &mut m);
        s.handle(Event::Connect { client: pa2, endpoint: "net.socket".into() }, &mut m);
        s.handle(Event::Connect { client: pb2, endpoint: "net.socket".into() }, &mut m);
        s.handle(Event::Exited { pid: pa2, code: 0 }, &mut m); // client a dies
        m.now = 1000;
        s.tick(&mut m);
        let owner_pid = s.pid_of("netd").unwrap();
        assert_eq!(m.granted, [(pb2, "net.socket".to_string(), owner_pid)]);
    }

    #[test]
    fn a_unit_with_a_grace_is_asked_before_it_is_ended() {
        let mut u = unit("svc", &["base"]);
        u.stop_grace_ms = Some(500);
        let mut s = Supervisor::new(vec![unit("base", &[]), u]).unwrap();
        let mut m = Mock::new();
        s.boot(&mut m);
        let p = pid_of(&s, "svc");
        // It goes by itself: never killed, and whatever it exits with is no failure.
        s.handle(Event::Stop { name: "svc".into() }, &mut m);
        assert_eq!((&m.asked[..], &m.killed[..]), (&[p][..], &[][..]));
        assert_eq!(s.next_wakeup(), Some(500));
        m.now = 499;
        s.tick(&mut m);
        s.handle(Event::Exited { pid: p, code: 1 }, &mut m);
        assert_eq!(s.state_of("svc"), Some(State::Stopped));
        assert!(m.killed.is_empty() && s.history(1).is_empty());
        // It does not: ended when the grace is over, once.
        s.handle(Event::Start { name: "svc".into() }, &mut m);
        let p = pid_of(&s, "svc");
        s.handle(Event::Stop { name: "svc".into() }, &mut m);
        m.now = 999;
        s.tick(&mut m);
        s.tick(&mut m);
        assert_eq!(m.killed, [p]);
        assert_eq!(s.next_wakeup(), None);
        s.handle(Event::Exited { pid: p, code: -1 }, &mut m);
        assert_eq!(s.state_of("svc"), Some(State::Stopped));
        // A second stop does not wait, and a broken dependency asks too.
        s.handle(Event::Start { name: "svc".into() }, &mut m);
        let (p, base) = (pid_of(&s, "svc"), pid_of(&s, "base"));
        s.handle(Event::Stop { name: "base".into() }, &mut m);
        s.handle(Event::Exited { pid: base, code: -1 }, &mut m);
        assert_eq!(m.asked.last(), Some(&p));
        assert!(!m.killed.contains(&p));
        s.handle(Event::Stop { name: "svc".into() }, &mut m);
        assert_eq!(m.killed.last(), Some(&p));
    }

    #[test]
    fn a_missed_health_check_restarts_the_service() {
        let mut u = unit("svc", &[]);
        u.health = Some(crate::unit::HealthCheck { interval_ms: 1000, timeout_ms: 200 });
        u.restart.base_ms = 100;
        let mut s = Supervisor::new(vec![u]).unwrap();
        let mut m = Mock::new();
        s.boot(&mut m);
        let p1 = pid_of(&s, "svc");
        m.now = 1000;
        s.tick(&mut m);
        assert_eq!(m.pinged, [p1]);
        s.handle(Event::Pong { pid: p1 }, &mut m);
        assert_eq!(s.probe(0).unwrap().answered, 1);
        assert_eq!(s.next_wakeup(), Some(2000));
        m.now = 2000;
        s.tick(&mut m);
        assert_eq!(m.pinged, [p1, p1]);
        m.now = 2200; // no answer
        s.tick(&mut m);
        assert_eq!(m.killed, [p1]);
        assert_eq!(s.state_of("svc"), Some(State::Backoff { until: 2300 }));
        assert_eq!(s.history(0).last().unwrap().code, EXIT_HEALTH);
        assert_eq!(s.history(0).last().unwrap().reason(), "missed a health check");
        // The late exit of the killed process changes nothing.
        s.handle(Event::Exited { pid: p1, code: -9 }, &mut m);
        assert_eq!(s.history(0).len(), 1);
        m.now = 2300;
        s.tick(&mut m);
        assert_ne!(pid_of(&s, "svc"), p1);
        assert_eq!(s.counts(0), (2, 1));
    }

    #[test]
    fn a_restart_loop_is_detected_even_when_each_run_looks_stable() {
        let mut u = unit("loopy", &[]);
        u.restart.backoff = Backoff::Fixed;
        u.restart.base_ms = 100;
        u.restart.stable_ms = 50; // every run counts as stable: the budget alone never stops it
        u.restart.loop_max = 3;
        u.restart.loop_window_ms = 10_000;
        let mut s = Supervisor::new(vec![u]).unwrap();
        let mut m = Mock::new();
        s.boot(&mut m);
        for k in 0..4 {
            let p = pid_of(&s, "loopy");
            m.now += 60;
            s.handle(Event::Exited { pid: p, code: 1 }, &mut m);
            m.now += 100;
            s.tick(&mut m);
            if k < 3 {
                assert!(matches!(s.state_of("loopy"), Some(State::Running { .. })), "run {}", k);
            }
        }
        assert_eq!(s.state_of("loopy"), Some(State::Failed));
        assert!(s.looped(0));
        assert_eq!(s.counts(0), (4, 3));
        assert_eq!(s.history(0).len(), 4);
        // An admin start clears the loop record.
        s.handle(Event::Start { name: "loopy".into() }, &mut m);
        assert!(!s.looped(0));
        assert!(matches!(s.state_of("loopy"), Some(State::Running { .. })));
    }

    #[test]
    fn history_keeps_the_last_exits() {
        let mut u = unit("h", &[]);
        u.restart.backoff = Backoff::Fixed;
        u.restart.base_ms = 10;
        u.restart.max = 100;
        u.restart.loop_max = 100;
        let mut s = Supervisor::new(vec![u]).unwrap();
        let mut m = Mock::new();
        s.boot(&mut m);
        for k in 0..(HISTORY_MAX as i32 + 3) {
            let p = pid_of(&s, "h");
            m.now += 10;
            s.handle(Event::Exited { pid: p, code: k + 1 }, &mut m);
            m.now += 10;
            s.tick(&mut m);
        }
        let h = s.history(0);
        assert_eq!(h.len(), HISTORY_MAX);
        assert_eq!(h[0].code, 4);
        assert_eq!(h.last().unwrap().reason(), "exited with code 11");
    }

    #[test]
    fn saved_state_moves_to_the_next_manager() {
        let mut p = Mock::new();
        let mut s = Supervisor::new(vec![unit("keeper", &[]), unit("gone", &[]), unit("empty", &[])]).unwrap();
        s.boot(&mut p);
        for (u, k, v) in [("keeper", "hostname", "aurora box"), ("keeper", "tz", "UTC+2"), ("gone", "a", "b")] {
            assert!(s.stash(pid_of(&s, u), k, v).is_ok());
        }
        let bytes = s.saved(1000);
        // The next one has other units, in another order.
        let next = || Supervisor::new(vec![unit("new", &[]), unit("keeper", &[])]).unwrap();
        let mut t = next();
        assert_eq!(t.load_saved(&bytes), 2);
        assert_eq!(t.stash[1], s.stash[0]);
        assert!(t.stash[0].is_empty());
        // Room for the first unit only, and bytes cut short or changed anywhere.
        assert_eq!(next().load_saved(&s.saved(bytes.len() - 1)), 2);
        assert!(s.saved(3).is_empty());
        for n in 0..bytes.len() {
            next().load_saved(&bytes[..n]);
            let mut bad = bytes.clone();
            bad[n] ^= 0xFF;
            next().load_saved(&bad);
        }
    }
    #[test]
    fn stashed_state_outlives_a_restart() {
        let mut u = unit("cfg", &[]);
        u.restart.base_ms = 10;
        let mut s = Supervisor::new(vec![u, unit("other", &[])]).unwrap();
        let mut m = Mock::new();
        s.boot(&mut m);
        let p1 = pid_of(&s, "cfg");
        assert!(s.stash(p1, "hostname", "aurora").is_ok());
        assert!(s.stash(p1, "tz", "UTC").is_ok());
        assert!(s.stash(p1, "tz", "").is_ok());
        assert_eq!(s.stash(p1, "bad key", "x"), Err("bad key"));
        assert_eq!(s.stash(pid_of(&s, "other") + 100, "k", "v"), Err("not a supervised service"));
        let long = "x".repeat(STASH_VALUE_MAX + 1);
        assert_eq!(s.stash(p1, "k", &long), Err("value too long"));
        for k in 0..STASH_MAX - 1 {
            assert!(s.stash(p1, &alloc::format!("k{}", k), "v").is_ok());
        }
        assert_eq!(s.stash(p1, "one-more", "v"), Err("full"));
        s.handle(Event::Exited { pid: p1, code: 1 }, &mut m);
        m.now = 10;
        s.tick(&mut m);
        let p2 = pid_of(&s, "cfg");
        assert_eq!(s.restore(p2, 0), Some(("hostname", "aurora")));
        assert_eq!(s.restore(p2, STASH_MAX), None);
        // Another service does not see it.
        assert_eq!(s.restore(pid_of(&s, "other"), 0), None);
    }
}
