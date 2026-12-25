//! Telemetry ingestion: validated, timestamped sensor readings.
//!
//! Readings arrive as sets (`wire::EV_TELEMETRY` records ending with a `TELE_END` record that carries the
//! count). A set is taken whole or not at all: a record that does not decode, a count that does not match or
//! a set past what [`SET_BURST`] allows is refused and counted. Every reading keeps its sample
//! time; anything older than [`wire::TELE_FRESH_MS`] is stale, and a stale or missing reading is reported as
//! such and is never acted on.
use crate::types::PowerSource;
use crate::wire::{self, Telemetry};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// One more set is welcome each time this long has passed (a flood from a broken source is refused).
pub const MIN_SET_INTERVAL_MS: u64 = 200;
/// Sets that may come at once: those that waited while this side was held up. The last one is the newest, and a
/// button is in one set only, so none of them may be lost.
pub const SET_BURST: u64 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    pub index: u8,
    pub value: Telemetry,
    pub at_ms: u64,
    pub injected: bool,
    pub unreadable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reject { BadRecord, CountMismatch, TooMany, TooFast, OutOfOrder }

#[derive(Default)]
pub struct Store {
    current: Vec<Reading>,
    pending: Vec<Reading>,
    pending_seq: Option<u64>,
    pub set_at: Option<u64>,
    paid: u64,
    last_seq: u64,
    pub sets: u64,
    pub rejected: u64,
    pub last_reject: Option<Reject>,
    /// Lid state in the previous set, to notice a close.
    /// Each lid by its index: open or not when last read.
    lids: Vec<(u8, bool)>,
    lid_closed_edge: bool,
    buttons: Vec<u8>,
}

/// What the policy needs, from fresh readings only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub source: Option<PowerSource>,
    pub battery_percent: Option<u8>,
    pub battery_critical: bool,
    pub battery_charging: bool,
    pub temp_mc: Option<i32>,
    pub passive_mc: Option<i32>,
    pub critical_mc: Option<i32>,
    /// Index of the zone the temperature is from.
    pub zone: Option<u8>,
    pub lid_open: Option<bool>,
    pub stale: bool,
    pub injected: bool,
}

impl Store {
    pub fn new() -> Self { Self::default() }
    /// An empty store, for statics.
    pub const EMPTY: Store = Store { current: Vec::new(), pending: Vec::new(), pending_seq: None, set_at: None, paid: 0, last_seq: 0, sets: 0,
        rejected: 0, last_reject: None, lids: Vec::new(), lid_closed_edge: false, buttons: Vec::new() };

    /// One record. `seq` is the kernel's set sequence; `now` the receive time.
    pub fn record(&mut self, seq: u64, kind: u64, index: u8, flags: u64, at_ms: u64, payload: &[u8; wire::NAME], now: u64) -> Result<bool, Reject> {
        if self.pending_seq != Some(seq) {
            if seq <= self.last_seq && self.last_seq != 0 { return self.refuse(Reject::OutOfOrder); }
            self.pending.clear();
            self.pending_seq = Some(seq);
        }
        let Some(value) = Telemetry::decode(kind, payload) else { self.pending_seq = None; self.pending.clear(); return self.refuse(Reject::BadRecord) };
        if let Telemetry::End { count } = value {
            self.pending_seq = None;
            if count as usize != self.pending.len() { self.pending.clear(); return self.refuse(Reject::CountMismatch); }
            // The time up to which sets have been paid for, at most a burst behind now.
            let from = self.paid.max(now.saturating_sub(MIN_SET_INTERVAL_MS * SET_BURST));
            if self.set_at.is_some() && from + MIN_SET_INTERVAL_MS > now { self.pending.clear(); return self.refuse(Reject::TooFast); }
            self.paid = from + MIN_SET_INTERVAL_MS;
            self.commit(seq, now);
            return Ok(true);
        }
        if self.pending.len() >= wire::TELE_SET_MAX { self.pending_seq = None; self.pending.clear(); return self.refuse(Reject::TooMany); }
        // A sample from the future is the receive time; one older than the receive time keeps its own.
        self.pending.push(Reading { index, value, at_ms: at_ms.min(now), injected: flags & wire::TF_INJECTED != 0, unreadable: flags & wire::TF_UNREADABLE != 0 });
        Ok(false)
    }

    fn refuse(&mut self, r: Reject) -> Result<bool, Reject> { self.rejected += 1; self.last_reject = Some(r); Err(r) }

    fn commit(&mut self, seq: u64, now: u64) {
        let set = core::mem::take(&mut self.pending);
        // Buttons are events, not states: kept for the daemon to take.
        for r in &set { if let Telemetry::Button { which } = r.value { self.buttons.push(which); } }
        self.current = set.into_iter().filter(|r| !matches!(r.value, Telemetry::Button { .. })).collect();
        self.last_seq = seq;
        self.set_at = Some(now);
        self.sets += 1;
        // Each lid on its own: firmware can describe one that is not there, and that one never changes.
        for r in &self.current {
            let (Telemetry::Lid { open }, false) = (r.value, r.unreadable) else { continue };
            match self.lids.iter_mut().find(|l| l.0 == r.index) {
                Some(l) => { if l.1 && !open { self.lid_closed_edge = true; } l.1 = open; }
                None => self.lids.push((r.index, open)),
            }
        }
    }

    /// True once after a lid went from open to closed.
    pub fn take_lid_closed(&mut self) -> bool { core::mem::take(&mut self.lid_closed_edge) }
    pub fn take_buttons(&mut self) -> Vec<u8> { core::mem::take(&mut self.buttons) }

    pub fn fresh(&self, r: &Reading, now: u64) -> bool { !r.unreadable && now.saturating_sub(r.at_ms) <= wire::TELE_FRESH_MS }

    /// The policy's view: fresh readings only. With no fresh set at all, everything is unknown.
    pub fn summary(&self, now: u64, cfg: &crate::policy::PolicyConfig) -> Summary {
        let mut s = Summary::default();
        let fresh: Vec<&Reading> = self.current.iter().filter(|r| self.fresh(r, now)).collect();
        s.stale = !self.current.is_empty() && fresh.len() < self.current.iter().filter(|r| !r.unreadable).count();
        s.injected = fresh.iter().any(|r| r.injected);
        // AC: online if any adapter is; battery only when every adapter says offline.
        let ac: Vec<bool> = fresh.iter().filter_map(|r| if let Telemetry::Ac { online } = r.value { Some(online) } else { None }).collect();
        if !ac.is_empty() { s.source = Some(if ac.iter().any(|&o| o) { PowerSource::Ac } else { PowerSource::Battery }); }
        // Battery: the lowest charge among the batteries read.
        for r in &fresh {
            if let Telemetry::Battery { percent, state, critical, .. } = r.value {
                if s.battery_percent.map_or(true, |p| percent < p) {
                    s.battery_percent = Some(percent);
                    s.battery_critical = critical;
                    s.battery_charging = matches!(state, wire::BAT_CHARGING | wire::BAT_FULL);
                }
            }
        }
        // Thermal: the zone furthest past (or closest to) its hot line.
        let mut best: Option<(i32, &Reading)> = None;
        for r in &fresh {
            if let Telemetry::Thermal { temp_mc, passive_mc, critical_mc } = r.value {
                let (_, hot, _) = crate::policy::thresholds(cfg, passive_mc, critical_mc);
                let margin = temp_mc - hot;
                if best.map_or(true, |(m, _)| margin > m) { best = Some((margin, r)); }
            }
        }
        if let Some((_, r)) = best {
            if let Telemetry::Thermal { temp_mc, passive_mc, critical_mc } = r.value {
                s.temp_mc = Some(temp_mc); s.passive_mc = passive_mc; s.critical_mc = critical_mc; s.zone = Some(r.index);
            }
        }
        for r in &fresh { if let Telemetry::Lid { open } = r.value { s.lid_open = Some(open && s.lid_open != Some(false)); } }
        s
    }

    /// Status lines: every reading with its age and whether it is fresh.
    pub fn lines(&self, now: u64) -> Vec<String> {
        let mut v = Vec::new();
        match self.set_at {
            None => { v.push(String::from("telemetry  none received yet: battery, temperature and AC state unknown")); return v; }
            Some(t) => v.push(format!("telemetry  {} set(s), last {} s ago, {} refused{}", self.sets, now.saturating_sub(t) / 1000, self.rejected,
                self.last_reject.map_or(String::new(), |r| format!(" (last: {:?})", r)))),
        }
        for r in &self.current {
            let age = now.saturating_sub(r.at_ms) / 1000;
            let tag = if r.unreadable { String::from("unreadable") } else if self.fresh(r, now) { format!("{} s old", age) } else { format!("STALE, {} s old; not acted on", age) };
            let inj = if r.injected { ", injected for a test" } else { "" };
            let what = match r.value {
                Telemetry::Ac { online } => format!("ac {}: {}", r.index, if online { "online" } else { "offline" }),
                Telemetry::Battery { percent, state, critical, health, minutes } => format!("battery {}: {}% {}{}{}{}", r.index, percent,
                    match state { wire::BAT_DISCHARGING => "discharging", wire::BAT_CHARGING => "charging", wire::BAT_FULL => "full", wire::BAT_IDLE => "idle", _ => "state unknown" },
                    if critical { ", critical (firmware)" } else { "" }, health.map_or(String::new(), |h| format!(", health {}%", h)),
                    minutes.map_or(String::new(), |m| format!(", {} min", m))),
                Telemetry::Thermal { temp_mc, passive_mc, critical_mc } => format!("thermal {}: {} C{}{}", r.index, mc(temp_mc),
                    passive_mc.map_or(String::new(), |p| format!(", passive {} C", mc(p))), critical_mc.map_or(String::new(), |c| format!(", critical {} C", mc(c)))),
                Telemetry::Fan { present, rpm } => format!("fan {}: {}{}", r.index, if present { "present" } else { "absent" }, rpm.map_or(String::from(", speed not reported"), |s| format!(", {} rpm", s))),
                Telemetry::Lid { open } => format!("lid {}: {}", r.index, if open { "open" } else { "closed" }),
                Telemetry::Button { .. } | Telemetry::End { .. } => continue,
            };
            v.push(format!("  {} ({}{})", what, tag, inj));
        }
        v
    }

    pub fn readings(&self) -> &[Reading] { &self.current }
    pub fn fans(&self) -> usize { self.current.iter().filter(|r| matches!(r.value, Telemetry::Fan { present: true, .. })).count() }
}

/// Milli-degrees as "92.5".
pub fn mc(v: i32) -> String {
    let neg = v < 0;
    let a = v.unsigned_abs();
    format!("{}{}.{}", if neg { "-" } else { "" }, a / 1000, (a % 1000) / 100)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::PolicyConfig;

    fn put(s: &mut Store, seq: u64, t: Telemetry, idx: u8, at: u64, now: u64) -> Result<bool, Reject> {
        s.record(seq, t.kind(), idx, 0, at, &t.encode(), now)
    }
    fn set(s: &mut Store, seq: u64, items: &[Telemetry], now: u64) -> Result<bool, Reject> {
        for (i, t) in items.iter().enumerate() { put(s, seq, *t, i as u8, now, now)?; }
        put(s, seq, Telemetry::End { count: items.len() as u8 }, 0, now, now)
    }
    fn machine() -> [Telemetry; 4] {
        [Telemetry::Ac { online: false },
         Telemetry::Battery { percent: 75, state: wire::BAT_DISCHARGING, critical: false, health: Some(93), minutes: Some(225) },
         Telemetry::Thermal { temp_mc: 40_000, passive_mc: Some(85_000), critical_mc: Some(100_000) },
         Telemetry::Thermal { temp_mc: 92_500, passive_mc: Some(85_000), critical_mc: Some(100_000) }]
    }

    #[test] fn a_whole_set_is_summarised() {
        let mut s = Store::new();
        assert_eq!(set(&mut s, 1, &machine(), 1000), Ok(true));
        let m = s.summary(1000, &PolicyConfig::default());
        assert_eq!(m.source, Some(PowerSource::Battery));
        assert_eq!(m.battery_percent, Some(75));
        assert_eq!((m.temp_mc, m.zone), (Some(92_500), Some(3)));
        assert!(!m.stale);
    }
    #[test] fn stale_readings_are_unknown() {
        let mut s = Store::new();
        set(&mut s, 1, &machine(), 1000).unwrap();
        let m = s.summary(1000 + wire::TELE_FRESH_MS + 1, &PolicyConfig::default());
        assert_eq!((m.source, m.battery_percent, m.temp_mc), (None, None, None));
        assert!(m.stale);
        assert!(s.lines(1000 + wire::TELE_FRESH_MS + 1).iter().any(|l| l.contains("STALE")));
    }
    #[test] fn a_bad_record_or_count_refuses_the_set() {
        let mut s = Store::new();
        set(&mut s, 1, &machine(), 1000).unwrap();
        let mut bad = Telemetry::Battery { percent: 50, state: 1, critical: false, health: None, minutes: None }.encode();
        bad[0] = 150;
        assert_eq!(s.record(2, wire::TELE_BATTERY, 0, 0, 2000, &bad, 2000), Err(Reject::BadRecord));
        put(&mut s, 3, Telemetry::Ac { online: true }, 0, 3000, 3000).unwrap();
        assert_eq!(put(&mut s, 3, Telemetry::End { count: 2 }, 0, 3000, 3000), Err(Reject::CountMismatch));
        // The earlier good set still stands.
        assert_eq!(s.summary(3000, &PolicyConfig::default()).battery_percent, Some(75));
        assert_eq!(s.rejected, 2);
    }
    #[test] fn floods_and_old_sequences_are_refused() {
        let mut s = Store::new();
        // As many as may have waited, at once; then one for each interval.
        for i in 0..SET_BURST { set(&mut s, 5 + i, &machine(), 10_000).unwrap(); }
        assert_eq!(set(&mut s, 20, &machine(), 10_100), Err(Reject::TooFast));
        set(&mut s, 21, &machine(), 10_200).unwrap();
        assert_eq!(set(&mut s, 22, &machine(), 10_399), Err(Reject::TooFast));
        assert_eq!(set(&mut s, 4, &machine(), 15_000), Err(Reject::OutOfOrder));
        let many = [Telemetry::Lid { open: true }; wire::TELE_SET_MAX + 1];
        assert_eq!(set(&mut s, 23, &many, 19_000), Err(Reject::TooMany));
    }
    /// The daemon was held up: two sets wait, the sleep button in the first, a closed lid in the second.
    #[test] fn sets_that_waited_together_all_count() {
        let mut s = Store::new();
        set(&mut s, 1, &[Telemetry::Lid { open: true }], 1000).unwrap();
        set(&mut s, 2, &[Telemetry::Lid { open: true }, Telemetry::Button { which: wire::BUTTON_SLEEP }], 5000).unwrap();
        set(&mut s, 3, &[Telemetry::Lid { open: false }], 5000).unwrap();
        assert_eq!(s.take_buttons(), [wire::BUTTON_SLEEP]);
        assert!(s.take_lid_closed());
    }
    #[test] fn each_lid_counts_on_its_own() {
        let lid = |open| Telemetry::Lid { open };
        let mut s = Store::new();
        set(&mut s, 1, &[lid(true), lid(true)], 1000).unwrap();
        set(&mut s, 2, &[lid(true), lid(false)], 2000).unwrap();
        assert!(s.take_lid_closed());
        set(&mut s, 3, &[lid(false), lid(false)], 3000).unwrap();
        assert!(s.take_lid_closed());
        set(&mut s, 4, &[lid(true), lid(false)], 4000).unwrap();
        assert!(!s.take_lid_closed());
    }
    #[test] fn lid_close_is_an_edge_and_buttons_are_events() {
        let mut s = Store::new();
        set(&mut s, 1, &[Telemetry::Lid { open: true }], 1000).unwrap();
        assert!(!s.take_lid_closed());
        set(&mut s, 2, &[Telemetry::Lid { open: false }, Telemetry::Button { which: 1 }], 2000).unwrap();
        assert!(s.take_lid_closed());
        assert!(!s.take_lid_closed());
        assert_eq!(s.take_buttons(), [1]);
        assert_eq!(s.readings().len(), 1);
    }
    #[test] fn unreadable_devices_are_not_values() {
        let mut s = Store::new();
        let b = Telemetry::Battery { percent: 0, state: 0, critical: false, health: None, minutes: None };
        s.record(1, b.kind(), 0, wire::TF_UNREADABLE, 1000, &b.encode(), 1000).unwrap();
        put(&mut s, 1, Telemetry::End { count: 1 }, 0, 1000, 1000).unwrap();
        assert_eq!(s.summary(1000, &PolicyConfig::default()).battery_percent, None);
    }
    #[test] fn decode_refuses_random_bytes_safely() {
        // A crude fuzz: every kind with pseudo-random payloads must decode or refuse, never panic, and what
        // decodes must encode back to a payload that decodes to the same value.
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        for _ in 0..20_000 {
            let mut b = [0u8; wire::NAME];
            for v in b.iter_mut() { x ^= x << 13; x ^= x >> 7; x ^= x << 17; *v = x as u8; }
            if x & 3 == 0 { b[0] &= 1; b[2] &= 1; }
            for kind in 0..10 {
                if let Some(t) = Telemetry::decode(kind, &b) { assert_eq!(Telemetry::decode(kind, &t.encode()), Some(t)); }
            }
            if let Some(o) = wire::Observed::decode(&b) { assert_eq!(wire::Observed::decode(&o.encode()), Some(o)); }
        }
    }
}
