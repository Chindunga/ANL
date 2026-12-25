//! Unit model plus a strict, minimal TOML-subset parser.
//!
//! Strictness is deliberate: unknown sections/keys are errors, so a typo in a
//! unit file fails at install time instead of silently changing behaviour.

use crate::calendar::{Calendar, WEEKDAYS};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    System,
    User,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Long-running service.
    Simple,
    /// Runs to completion; dependents wait for a clean exit.
    Oneshot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ready {
    /// Considered up as soon as the process is spawned.
    Spawn,
    /// Up only after the service sends a readiness notification.
    Notify,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartPolicy {
    Never,
    OnFailure,
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backoff {
    Fixed,
    Exponential,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restart {
    pub policy: RestartPolicy,
    /// Maximum consecutive restarts before the unit is marked Failed.
    pub max: u32,
    pub backoff: Backoff,
    pub base_ms: u64,
    /// Uptime after which the failure counter resets.
    pub stable_ms: u64,
    /// Restart-loop detection: more than `loop_max` starts within `loop_window_ms` marks the unit failed
    /// (`restart loop`), whatever the budget says. Catches a service that crashes just after `stable_ms`
    /// over and over, which the budget alone never stops.
    pub loop_max: u32,
    pub loop_window_ms: u64,
}

impl Default for Restart {
    fn default() -> Self {
        Restart {
            policy: RestartPolicy::OnFailure,
            max: 5,
            backoff: Backoff::Exponential,
            base_ms: 500,
            stable_ms: 10_000,
            loop_max: 10,
            loop_window_ms: 300_000,
        }
    }
}

/// A timed job (`[timer]`): a oneshot unit started `first_ms` after it may run, then again `every_ms` after each
/// start (0: once only). A run that is still going when the next falls due is not started twice.
/// With `calendar` (`at = "HH:MM"`, and `days` or `day`) it runs at those wall-clock times instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timer {
    pub first_ms: u64,
    pub every_ms: u64,
    pub calendar: Option<Calendar>,
}

const TIMER: Timer = Timer { first_ms: 0, every_ms: 0, calendar: None };

/// A liveness check (`[health]`): every `interval_ms` init sends the service `ping` and expects `pong` within
/// `timeout_ms`; a missed answer ends the process and counts as a failure (code [`EXIT_HEALTH`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HealthCheck {
    pub interval_ms: u64,
    pub timeout_ms: u64,
}

/// The longest `[stop] grace_ms`: well below the time the kernel waits for init before it powers off.
pub const MAX_STOP_GRACE_MS: u64 = 2_000;

/// Resource limits (`[limits]`), set by the platform before the process runs its first instruction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Limits {
    /// CPU seconds per start.
    pub cpu_s: Option<u64>,
    /// Memory (heap and mappings) in MiB.
    pub memory_mb: Option<u64>,
    /// System-call groups the service keeps (`console`, `memory`, `files`, `proc`, `signal`, `ipc`, `socket`,
    /// `net`); `None` keeps them all.
    pub calls: Option<Vec<String>>,
}

impl Limits {
    pub fn is_empty(&self) -> bool { self.cpu_s.is_none() && self.memory_mb.is_none() && self.calls.is_none() }
}

/// The call groups `[limits] calls` may name.
pub const CALL_GROUPS: [&str; 8] = ["console", "memory", "files", "proc", "signal", "ipc", "socket", "net"];

/// Exit codes the supervisor records for ends it caused or inferred (real exit codes are kept as they are).
pub const EXIT_SPAWN_FAILED: i32 = -1;
pub const EXIT_NEVER_READY: i32 = -2;
pub const EXIT_READY_TIMEOUT: i32 = -3;
pub const EXIT_HEALTH: i32 = -4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    pub name: String,
    pub exec: String,
    pub args: Vec<String>,
    pub scope: Scope,
    pub kind: Kind,
    pub ready: Ready,
    /// With `ready = notify`: how long to wait before counting a failure.
    pub ready_timeout_ms: u64,
    /// Hard dependencies: must exist and be satisfied (or the unit is Blocked).
    pub requires: Vec<String>,
    /// Soft dependencies: ordering only, ignored if absent or broken.
    pub wants: Vec<String>,
    /// Pure ordering, ignored if absent.
    pub after: Vec<String>,
    pub on_demand: bool,
    /// Endpoints owned by init on behalf of this unit.
    pub endpoints: Vec<String>,
    /// Capabilities granted to the service (enforced by the platform layer).
    pub caps: Vec<String>,
    pub restart: Restart,
    pub timer: Option<Timer>,
    pub health: Option<HealthCheck>,
    /// `[stop] grace_ms`: init asks the running service to `stop` and ends it only this much later, if it is still
    /// there. Without it a stop ends the process at once.
    pub stop_grace_ms: Option<u64>,
    pub limits: Limits,
}

impl Unit {
    pub fn new(name: &str, exec: &str) -> Self {
        Unit {
            name: name.to_string(),
            exec: exec.to_string(),
            args: Vec::new(),
            scope: Scope::System,
            kind: Kind::Simple,
            ready: Ready::Spawn,
            ready_timeout_ms: 5_000,
            requires: Vec::new(),
            wants: Vec::new(),
            after: Vec::new(),
            on_demand: false,
            endpoints: Vec::new(),
            caps: Vec::new(),
            restart: Restart::default(),
            timer: None,
            health: None,
            stop_grace_ms: None,
            limits: Limits::default(),
        }
    }
}

pub fn filter_scope(units: Vec<Unit>, scope: Scope) -> Vec<Unit> {
    units.into_iter().filter(|u| u.scope == scope).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    Syntax { line: usize, msg: &'static str },
    UnknownSection { line: usize, name: String },
    UnknownKey { line: usize, section: String, key: String },
    BadValue { line: usize, key: String },
    Missing(&'static str),
    Invalid(&'static str),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::Syntax { line, msg } => write!(f, "line {}: {}", line, msg),
            ParseError::UnknownSection { line, name } => {
                write!(f, "line {}: unknown section [{}]", line, name)
            }
            ParseError::UnknownKey { line, section, key } => {
                write!(f, "line {}: unknown key '{}' in [{}]", line, key, section)
            }
            ParseError::BadValue { line, key } => write!(f, "line {}: bad value for '{}'", line, key),
            ParseError::Missing(k) => write!(f, "missing required key {}", k),
            ParseError::Invalid(m) => write!(f, "invalid unit: {}", m),
        }
    }
}

enum Value {
    Str(String),
    Int(u64),
    Bool(bool),
    List(Vec<String>),
}

impl Value {
    fn into_string(self) -> Option<String> {
        if let Value::Str(s) = self { Some(s) } else { None }
    }
    fn into_u64(self) -> Option<u64> {
        if let Value::Int(n) = self { Some(n) } else { None }
    }
    fn into_bool(self) -> Option<bool> {
        if let Value::Bool(b) = self { Some(b) } else { None }
    }
    fn into_list(self) -> Option<Vec<String>> {
        if let Value::List(l) = self { Some(l) } else { None }
    }
}

fn strip_comment(line: &str) -> &str {
    let mut in_str = false;
    let mut in_lit = false;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        if in_lit {
            in_lit = c != '\'';
        } else if in_str {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
        } else if c == '"' {
            in_str = true;
        } else if c == '\'' {
            in_lit = true;
        } else if c == '#' {
            return &line[..i];
        }
    }
    line
}

fn parse_string(s: &str) -> Option<(String, &str)> {
    let mut chars = s.char_indices();
    match chars.next() {
        Some((_, '"')) => {}
        // A TOML literal string: no escapes, ends at the next single quote.
        Some((_, '\'')) => {
            let end = s[1..].find('\'')? + 1;
            let body = &s[1..end];
            return (!body.contains('\n')).then(|| (String::from(body), &s[end + 1..]));
        }
        _ => return None,
    }
    let mut out = String::new();
    let mut escaped = false;
    for (i, c) in chars {
        if escaped {
            match c {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                't' => out.push('\t'),
                _ => return None,
            }
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '"' {
            return Some((out, &s[i + 1..]));
        } else {
            out.push(c);
        }
    }
    None
}

fn parse_list(mut s: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    loop {
        s = s.trim_start();
        if s.is_empty() {
            return Some(out);
        }
        let (item, rest) = parse_string(s)?;
        out.push(item);
        s = rest.trim_start();
        if s.is_empty() {
            return Some(out);
        }
        s = s.strip_prefix(',')?;
    }
}

fn parse_value(raw: &str) -> Option<Value> {
    if raw.starts_with('"') || raw.starts_with('\'') {
        let (s, rest) = parse_string(raw)?;
        return if rest.trim().is_empty() { Some(Value::Str(s)) } else { None };
    }
    if let Some(inner) = raw.strip_prefix('[') {
        let inner = inner.strip_suffix(']')?;
        return parse_list(inner).map(Value::List);
    }
    match raw {
        "true" => return Some(Value::Bool(true)),
        "false" => return Some(Value::Bool(false)),
        _ => {}
    }
    raw.parse::<u64>().ok().map(Value::Int)
}

fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

pub fn parse(src: &str) -> Result<Unit, ParseError> {
    let mut unit = Unit::new("", "");
    let mut section = String::new();
    let mut have_name = false;
    let (mut calendar, mut have_at) = (None::<Calendar>, false);
    let mut have_exec = false;

    for (i, raw) in src.lines().enumerate() {
        let line_no = i + 1;
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            let name = rest
                .strip_suffix(']')
                .ok_or(ParseError::Syntax { line: line_no, msg: "unterminated section header" })?
                .trim();
            match name {
                "service" | "deps" | "activation" | "caps" | "restart" | "timer" | "health" | "stop" | "limits" => section = name.to_string(),
                _ => return Err(ParseError::UnknownSection { line: line_no, name: name.to_string() }),
            }
            continue;
        }
        let (key, val) = line
            .split_once('=')
            .ok_or(ParseError::Syntax { line: line_no, msg: "expected key = value" })?;
        let key = key.trim();
        let bad = || ParseError::BadValue { line: line_no, key: key.to_string() };
        let val = parse_value(val.trim()).ok_or_else(&bad)?;

        match (section.as_str(), key) {
            ("service", "name") => {
                let n = val.into_string().ok_or_else(&bad)?;
                if !valid_name(&n) {
                    return Err(bad());
                }
                unit.name = n;
                have_name = true;
            }
            ("service", "exec") => {
                unit.exec = val.into_string().ok_or_else(&bad)?;
                have_exec = true;
            }
            ("service", "args") => unit.args = val.into_list().ok_or_else(&bad)?,
            ("service", "scope") => {
                unit.scope = match val.into_string().ok_or_else(&bad)?.as_str() {
                    "system" => Scope::System,
                    "user" => Scope::User,
                    _ => return Err(bad()),
                }
            }
            ("service", "kind") => {
                unit.kind = match val.into_string().ok_or_else(&bad)?.as_str() {
                    "simple" => Kind::Simple,
                    "oneshot" => Kind::Oneshot,
                    _ => return Err(bad()),
                }
            }
            ("service", "ready") => {
                unit.ready = match val.into_string().ok_or_else(&bad)?.as_str() {
                    "spawn" => Ready::Spawn,
                    "notify" => Ready::Notify,
                    _ => return Err(bad()),
                }
            }
            ("service", "ready_timeout_ms") => {
                unit.ready_timeout_ms = val.into_u64().ok_or_else(&bad)?
            }
            ("deps", "requires") => unit.requires = val.into_list().ok_or_else(&bad)?,
            ("deps", "wants") => unit.wants = val.into_list().ok_or_else(&bad)?,
            ("deps", "after") => unit.after = val.into_list().ok_or_else(&bad)?,
            ("activation", "on_demand") => unit.on_demand = val.into_bool().ok_or_else(&bad)?,
            ("activation", "endpoints") => unit.endpoints = val.into_list().ok_or_else(&bad)?,
            ("caps", "grant") => unit.caps = val.into_list().ok_or_else(&bad)?,
            ("restart", "policy") => {
                unit.restart.policy = match val.into_string().ok_or_else(&bad)?.as_str() {
                    "never" => RestartPolicy::Never,
                    "on-failure" => RestartPolicy::OnFailure,
                    "always" => RestartPolicy::Always,
                    _ => return Err(bad()),
                }
            }
            ("restart", "max") => {
                let n = val.into_u64().ok_or_else(&bad)?;
                unit.restart.max = u32::try_from(n).map_err(|_| bad())?;
            }
            ("restart", "backoff") => {
                unit.restart.backoff = match val.into_string().ok_or_else(&bad)?.as_str() {
                    "fixed" => Backoff::Fixed,
                    "exponential" => Backoff::Exponential,
                    _ => return Err(bad()),
                }
            }
            ("restart", "base_ms") => unit.restart.base_ms = val.into_u64().ok_or_else(&bad)?,
            ("restart", "stable_ms") => unit.restart.stable_ms = val.into_u64().ok_or_else(&bad)?,
            ("restart", "loop_max") => {
                let n = val.into_u64().filter(|&n| (1..=1000).contains(&n)).ok_or_else(&bad)?;
                unit.restart.loop_max = n as u32;
            }
            ("restart", "loop_window_s") => {
                unit.restart.loop_window_ms = val.into_u64().filter(|&n| (1..=86_400).contains(&n)).ok_or_else(&bad)? * 1000
            }
            ("health", "interval_s") => {
                let h = unit.health.get_or_insert(HealthCheck { interval_ms: 0, timeout_ms: 2000 });
                h.interval_ms = val.into_u64().filter(|&n| (1..=3600).contains(&n)).ok_or_else(&bad)? * 1000;
            }
            ("health", "timeout_ms") => {
                let h = unit.health.get_or_insert(HealthCheck { interval_ms: 0, timeout_ms: 2000 });
                h.timeout_ms = val.into_u64().filter(|&n| (100..=60_000).contains(&n)).ok_or_else(&bad)?;
            }
            ("stop", "grace_ms") => {
                unit.stop_grace_ms = Some(val.into_u64().filter(|n| (1..=MAX_STOP_GRACE_MS).contains(n)).ok_or_else(&bad)?)
            }
            ("limits", "cpu_s") => unit.limits.cpu_s = Some(val.into_u64().filter(|&n| (1..=86_400).contains(&n)).ok_or_else(&bad)?),
            ("limits", "memory_mb") => unit.limits.memory_mb = Some(val.into_u64().filter(|&n| (1..=4096).contains(&n)).ok_or_else(&bad)?),
            ("limits", "calls") => {
                let l = val.into_list().ok_or_else(&bad)?;
                if l.iter().any(|g| !CALL_GROUPS.contains(&g.as_str())) {
                    return Err(bad());
                }
                unit.limits.calls = Some(l);
            }
            ("timer", "first_s") => {
                let t = unit.timer.get_or_insert(TIMER);
                t.first_ms = val.into_u64().filter(|&n| n <= MAX_TIMER_S).ok_or_else(&bad)? * 1000;
            }
            ("timer", "at") => {
                have_at = true;
                calendar.get_or_insert_default().at = val.into_string().as_deref().and_then(parse_time_of_day).ok_or_else(&bad)?;
            }
            ("timer", "days") => {
                let mut days = 0;
                for d in val.into_list().filter(|l| !l.is_empty()).ok_or_else(&bad)? {
                    days |= 1u8 << WEEKDAYS.iter().position(|w| *w == d).ok_or_else(&bad)?;
                }
                calendar.get_or_insert_default().days = days;
            }
            ("timer", "day") => calendar.get_or_insert_default().day = val.into_u64().filter(|n| (1..=31).contains(n)).ok_or_else(&bad)? as u8,
            ("timer", "catch_up") => calendar.get_or_insert_default().catch_up = val.into_bool().ok_or_else(&bad)?,
            ("timer", "every_s") => {
                let t = unit.timer.get_or_insert(TIMER);
                t.every_ms = val.into_u64().filter(|&n| n <= MAX_TIMER_S).ok_or_else(&bad)? * 1000;
            }
            ("", _) => {
                return Err(ParseError::Syntax { line: line_no, msg: "key outside any section" })
            }
            (sec, k) => {
                return Err(ParseError::UnknownKey {
                    line: line_no,
                    section: sec.to_string(),
                    key: k.to_string(),
                })
            }
        }
    }

    if !have_name {
        return Err(ParseError::Missing("service.name"));
    }
    if !have_exec {
        return Err(ParseError::Missing("service.exec"));
    }
    if unit.on_demand && unit.endpoints.is_empty() {
        return Err(ParseError::Missing("activation.endpoints"));
    }
    if unit.kind == Kind::Oneshot && unit.ready == Ready::Notify {
        return Err(ParseError::Invalid("oneshot units cannot use ready = \"notify\""));
    }
    if let Some(c) = calendar {
        if unit.timer.is_some() {
            return Err(ParseError::Invalid("a [timer] takes either at or first_s and every_s"));
        }
        if !have_at {
            return Err(ParseError::Missing("timer.at"));
        }
        if c.days != 0 && c.day != 0 {
            return Err(ParseError::Invalid("a [timer] takes either days or day"));
        }
        unit.timer = Some(Timer { calendar: Some(c), ..TIMER });
    }
    if unit.timer.is_some() && (unit.kind != Kind::Oneshot || unit.on_demand) {
        return Err(ParseError::Invalid("a [timer] needs kind = \"oneshot\" and no on-demand activation"));
    }
    if unit.health.is_some_and(|h| h.interval_ms == 0) {
        return Err(ParseError::Missing("health.interval_s"));
    }
    if unit.health.is_some() && unit.kind == Kind::Oneshot {
        return Err(ParseError::Invalid("a [health] check needs a long-running (simple) unit"));
    }
    if unit.stop_grace_ms.is_some() && unit.kind == Kind::Oneshot {
        return Err(ParseError::Invalid("a [stop] grace needs a long-running (simple) unit"));
    }
    Ok(unit)
}

/// `"HH:MM"` or `"HH:MM:SS"` as seconds into the day.
pub fn parse_time_of_day(s: &str) -> Option<u32> {
    let mut parts = s.split(':');
    let h: u32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let sec: u32 = match parts.next() { Some(x) => x.parse().ok()?, None => 0 };
    if parts.next().is_some() || h > 23 || m > 59 || sec > 59 { return None; }
    Some(h * 3600 + m * 60 + sec)
}

/// Longest timer setting: 30 days.
pub const MAX_TIMER_S: u64 = 30 * 24 * 3600;

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = r##"
# network daemon
[service]
name = "netd"
exec = "/sys/services/netd"   # trailing comment
args = ["--mode", "quiet # not a comment"]
scope = "system"

[deps]
requires = ["devmgr"]
after = ["logd",]

[activation]
on_demand = true
endpoints = ["net.socket"]

[caps]
grant = ["ipc:devmgr", "mem:dma:nic0"]

[restart]
policy = "on-failure"
max = 5
backoff = "exp"
"##;

    #[test]
    fn rejects_bad_enum_value() {
        assert!(matches!(parse(FULL), Err(ParseError::BadValue { .. })));
    }

    #[test]
    fn parses_full_unit() {
        let src = FULL.replace("\"exp\"", "\"exponential\"");
        let u = parse(&src).unwrap();
        assert_eq!(u.name, "netd");
        assert_eq!(u.args, ["--mode", "quiet # not a comment"]);
        assert_eq!(u.requires, ["devmgr"]);
        assert_eq!(u.after, ["logd"]);
        assert!(u.on_demand);
        assert_eq!(u.caps.len(), 2);
        assert_eq!(u.restart.max, 5);
        assert_eq!(u.restart.backoff, Backoff::Exponential);
    }

    #[test]
    fn unknown_key_is_an_error() {
        let src = "[service]\nname = \"a\"\nexec = \"/x\"\nexecc = \"/y\"\n";
        assert!(matches!(parse(src), Err(ParseError::UnknownKey { .. })));
    }

    #[test]
    fn unknown_section_is_an_error() {
        assert!(matches!(parse("[bogus]\n"), Err(ParseError::UnknownSection { .. })));
    }

    #[test]
    fn missing_exec_is_an_error() {
        assert_eq!(parse("[service]\nname = \"a\"\n"), Err(ParseError::Missing("service.exec")));
    }

    #[test]
    fn on_demand_needs_endpoints() {
        let src = "[service]\nname=\"a\"\nexec=\"/x\"\n[activation]\non_demand=true\n";
        assert_eq!(parse(src), Err(ParseError::Missing("activation.endpoints")));
    }

    #[test]
    fn parses_ready_mode_and_rejects_oneshot_notify() {
        let ok = "[service]\nname=\"a\"\nexec=\"/x\"\nready=\"notify\"\nready_timeout_ms=250\n";
        let u = parse(ok).unwrap();
        assert_eq!((u.ready, u.ready_timeout_ms), (Ready::Notify, 250));
        let bad = format!("{}kind=\"oneshot\"\n", ok);
        assert!(matches!(parse(&bad), Err(ParseError::Invalid(_))));
    }

    #[test]
    fn parses_calendar_timers() {
        let ok = "[service]\nname=\"t\"\nexec=\"hello\"\nkind=\"oneshot\"\n[timer]\nat=\"03:30\"\n";
        let of = |src: &str| parse(src).unwrap().timer.unwrap().calendar.unwrap();
        let daily = Calendar { at: 3 * 3600 + 30 * 60, ..Calendar::default() };
        assert_eq!(parse(ok).unwrap().timer, Some(Timer { calendar: Some(daily), ..TIMER }));
        assert_eq!(of(&format!("{ok}days=[\"sun\", \"mon\"]\ncatch_up=true\n")), Calendar { days: 0b100_0001, catch_up: true, ..daily });
        // In any order.
        assert_eq!(of(&ok.replace("at=", "day=31\nat=")), Calendar { day: 31, ..daily });
        for bad in ["days=[]", "days=[\"monday\"]", "days=\"mon\"", "day=0", "day=32", "catch_up=1"] {
            assert!(matches!(parse(&format!("{ok}{bad}\n")), Err(ParseError::BadValue { .. })), "{bad}");
        }
        assert!(matches!(parse(&format!("{ok}days=[\"mon\"]\nday=1\n")), Err(ParseError::Invalid(_))));
        assert!(matches!(parse(&ok.replace("at=\"03:30\"", "days=[\"mon\"]")), Err(ParseError::Missing("timer.at"))));
        assert_eq!(parse_time_of_day("23:59:59"), Some(86_399));
        for bad in ["24:00", "12:60", "7", "12:00:00:00", "aa:bb"] { assert_eq!(parse_time_of_day(bad), None, "{bad}"); }
        assert!(parse(&ok.replace("at=\"03:30\"", "at=\"25:00\"")).is_err());
        assert!(matches!(parse(&format!("{ok}every_s=60\n")), Err(ParseError::Invalid(_))));
        assert!(matches!(parse(&format!("{ok}first_s=0\n")), Err(ParseError::Invalid(_))));
    }

    #[test]
    fn parses_timers_and_checks_their_kind() {
        let ok = "[service]\nname=\"t\"\nexec=\"hello\"\nkind=\"oneshot\"\n[timer]\nfirst_s=3\nevery_s=60\n";
        assert_eq!(parse(ok).unwrap().timer, Some(Timer { first_ms: 3000, every_ms: 60_000, calendar: None }));
        let simple = ok.replace("kind=\"oneshot\"\n", "");
        assert!(matches!(parse(&simple), Err(ParseError::Invalid(_))));
        let long = ok.replace("every_s=60", "every_s=2592001");
        assert!(matches!(parse(&long), Err(ParseError::BadValue { .. })));
        assert!(matches!(parse(&ok.replace("first_s", "start_s")), Err(ParseError::UnknownKey { .. })));
    }

    #[test]
    fn rejects_bad_names() {
        assert!(parse("[service]\nname = \"a b\"\nexec = \"/x\"\n").is_err());
    }

    #[test]
    fn literal_strings() {
        let u = parse("[service]\nname = 'lit' # a comment\nexec = 'C:\\x#y'\n[caps]\ngrant = ['ipc:a', \"ipc:b\"]\n").unwrap();
        assert_eq!(u.name, "lit");
        assert_eq!(u.exec, "C:\\x#y");
        assert!(parse("[service]\nname = 'open\nexec = 'x'\n").is_err());
    }
}
