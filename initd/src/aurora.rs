//! AuroraOS adapter: runs the supervisor on the kernel ABI that exists today
//! (ABI 1.4), not the draft channel/handle ABI in [`crate::kernel`].
//!
//! What Aurora gives init, and how it is used:
//! * `spawn(name)` starts a signed program from `/bin` as a child of init, so
//!   a unit's `exec` is a program name (`"echod"` or `"/bin/echod"`). There
//!   is no argument vector and no capability grant at spawn, so units with
//!   `args` or with non-`ipc:` capabilities are refused at load ([`check`]).
//!   A caller has at most 8 children at once; a ninth spawn fails and counts
//!   as a failed start under the unit's restart policy.
//! * `wait(0, WNOHANG)` collects exits. Exits are not messages, so the loop
//!   polls at most every [`POLL_MS`] while it sleeps in `msg_recv`.
//! * `msg_send`/`msg_recv` carry small text messages (at most 120 bytes, 4
//!   queued per process). The kernel stamps the sender's pid, so a service
//!   cannot report readiness or ask for a connection as someone else.
//! * There are no channels: a granted connection is an introduction. Init
//!   tells the owner `client <endpoint> <pid>` first, then tells the client
//!   `granted <endpoint> <owner pid>`; the two then message each other
//!   directly. The kernel lets any process of the same user message any
//!   other, so `ipc:` capabilities decide whom init introduces, and the
//!   owner should serve only the clients init announced (as `echod` does).
//!
//! Messages a supervised service may send to init (its parent):
//! `ready`, `connect <endpoint>`. Messages from processes init does not
//! supervise (an administrator's tool, or the kernel for the `services`
//! call): `status`, `start <unit>`, `stop <unit>`, `restart <unit>`,
//! `activate <endpoint>`. A service cannot control init. Only the kernel
//! (pid 0) may send `shutdown` (stop every unit, dependents first, then exit)
//! and `exit <pid>` (a child ended; asked for with `wait` flag `WNOTIFY`).
//!
//! After every change init publishes its unit table to the kernel
//! ([`Sys::report`], the `svc_report` call), which `services` shows.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::platform::{DenyReason, Event, Pid, Platform, SpawnError};
use crate::supervisor::{Health, State, Supervisor};
use crate::unit::{Scope, Unit};

/// Children init may have at once on Aurora (`sysabi::INIT_MAX_CHILDREN`; other processes get 8).
pub const MAX_CHILDREN: usize = 24;
/// Largest message payload (`sysabi::MSG_MAX`).
pub const MSG_MAX: usize = 120;
/// Longest endpoint name, so every protocol message fits in [`MSG_MAX`].
pub const ENDPOINT_MAX: usize = 64;
/// Longest program name accepted in `exec`.
pub const PROGRAM_MAX: usize = 32;
/// Longest sleep in `msg_recv`. Exits arrive as kernel messages, so this is
/// only a safety net in case a notice was dropped (full queue).
pub const POLL_MS: u64 = 1000;

/// The `/bin` program a unit runs: `"name"` or `"/bin/name"`.
pub fn program(exec: &str) -> Option<&str> {
    let n = exec.strip_prefix("/bin/").unwrap_or(exec);
    let ok = !n.is_empty()
        && n.len() <= PROGRAM_MAX
        && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if ok { Some(n) } else { None }
}

/// Reasons a set of units cannot run on Aurora as written. Empty means fine.
pub fn check(units: &[Unit]) -> Vec<String> {
    let mut bad = Vec::new();
    for u in units {
        if program(&u.exec).is_none() {
            bad.push(format!("{}: exec \"{}\" is not a program in /bin", u.name, u.exec));
        }
        if !u.args.is_empty() {
            bad.push(format!("{}: args are not supported (spawn takes no arguments)", u.name));
        }
        if u.scope == Scope::User {
            bad.push(format!("{}: scope \"user\" needs the per-user manager, which is not built", u.name));
        }
        for c in u.caps.iter().filter(|c| !c.starts_with("ipc:")) {
            bad.push(format!("{}: capability \"{}\" cannot be granted (spawn grants none)", u.name, c));
        }
        for e in &u.endpoints {
            if e.is_empty() || e.len() > ENDPOINT_MAX || e.contains(' ') {
                bad.push(format!("{}: endpoint \"{}\" must be 1 to {} characters without spaces", u.name, e, ENDPOINT_MAX));
            }
        }
    }
    bad
}

/// A message to init, decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request<'a> {
    Ready,
    /// `version`: init answers `svc <SVC_VERSION>`, so a program can tell which grammar it speaks.
    Version,
    Connect(&'a str),
    Status,
    Start(&'a str),
    Stop(&'a str),
    Activate(&'a str),
    Restart(&'a str),
    /// Kernel only: stop everything and exit.
    Shutdown,
    /// Kernel only: a child ended (the pid is informative; init reaps any).
    ChildExit,
}

impl Request<'_> {
    /// Requests only a process outside init's supervision may make.
    pub fn is_admin(&self) -> bool {
        !matches!(self, Request::Ready | Request::Connect(_) | Request::Version)
    }
    /// Requests only the kernel (pid 0) may make.
    pub fn is_kernel(&self) -> bool {
        matches!(self, Request::Shutdown | Request::ChildExit)
    }
}

pub fn decode(msg: &[u8]) -> Option<Request<'_>> {
    let s = core::str::from_utf8(msg).ok()?.trim();
    let (verb, arg) = match s.split_once(' ') {
        Some((v, a)) => (v, a.trim()),
        None => (s, ""),
    };
    let named = |a: &str| !a.is_empty() && !a.contains(' ');
    match verb {
        "ready" if arg.is_empty() => Some(Request::Ready),
        "version" if arg.is_empty() => Some(Request::Version),
        "status" if arg.is_empty() => Some(Request::Status),
        "connect" if named(arg) => Some(Request::Connect(arg)),
        "start" if named(arg) => Some(Request::Start(arg)),
        "stop" if named(arg) => Some(Request::Stop(arg)),
        "activate" if named(arg) => Some(Request::Activate(arg)),
        "restart" if named(arg) => Some(Request::Restart(arg)),
        "shutdown" if arg.is_empty() => Some(Request::Shutdown),
        "exit" if arg.parse::<u32>().is_ok() => Some(Request::ChildExit),
        _ => None,
    }
}

/// The version of this text protocol (docs/IPC.md, "Service manager messages"). It changes when a verb is
/// removed or an answer changes shape; adding a verb keeps it.
pub const SVC_VERSION: u32 = 1;

pub fn deny_text(r: DenyReason) -> &'static str {
    match r {
        DenyReason::NoSuchEndpoint => "no-such-endpoint",
        DenyReason::UnknownClient => "unknown-client",
        DenyReason::NotPermitted => "not-permitted",
        DenyReason::Unavailable => "unavailable",
        DenyReason::Busy => "busy",
    }
}

/// What init tells a client about its connection request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply<'a> {
    /// `granted <endpoint> <owner pid>`
    Granted { endpoint: &'a str, owner: u32 },
    /// `refused <endpoint> <reason>`
    Refused { endpoint: &'a str, reason: &'a str },
    /// `client <endpoint> <client pid>`, sent to the owner.
    Client { endpoint: &'a str, client: u32 },
}

/// Parses a message from init (for services and clients).
pub fn parse_reply(msg: &[u8]) -> Option<Reply<'_>> {
    let s = core::str::from_utf8(msg).ok()?.trim();
    let mut w = s.split(' ');
    let (verb, endpoint, last) = (w.next()?, w.next()?, w.next()?);
    if w.next().is_some() {
        return None;
    }
    match verb {
        "granted" => Some(Reply::Granted { endpoint, owner: last.parse().ok()? }),
        "refused" => Some(Reply::Refused { endpoint, reason: last }),
        "client" => Some(Reply::Client { endpoint, client: last.parse().ok()? }),
        _ => None,
    }
}

/// The system calls init needs; `aurora_userland` provides the real ones.
pub trait Sys {
    /// Start a `/bin` program as a child; `Err` carries the kernel's reason.
    fn spawn(&mut self, program: &str) -> Result<Pid, &'static str>;
    fn kill(&mut self, pid: Pid);
    fn now_ms(&self) -> u64;
    /// Seconds since 1970 (UTC), if known.
    fn wall_s(&self) -> Option<u64> { None }
    /// Queue a message; false if the receiver is gone or its queue is full.
    fn send(&mut self, to: Pid, msg: &[u8]) -> bool;
    /// One exited child and its exit code, without blocking.
    fn reap(&mut self) -> Option<(Pid, i64)>;
    /// Wait up to `timeout_ms` for a message; the payload goes into `buf`.
    fn recv(&mut self, buf: &mut [u8], timeout_ms: u64) -> Option<(Pid, usize)>;
    /// One line for init's log (the console on Aurora).
    fn log(&mut self, line: &str);
    /// Publish the unit table (at most [`REPORT_MAX`] bytes) for `services`.
    fn report(&mut self, _table: &str) {}
}

/// Largest unit table the kernel keeps (`sysabi::SVC_REPORT_MAX`).
pub const REPORT_MAX: usize = 2048;

/// [`Platform`] over Aurora system calls.
pub struct AuroraPlatform<S: Sys> {
    pub sys: S,
}

impl<S: Sys> AuroraPlatform<S> {
    fn say(&mut self, to: Pid, msg: &str) {
        if !self.sys.send(to, msg.as_bytes()) {
            let line = format!("initd: could not deliver \"{}\" to pid {}", msg, to);
            self.sys.log(&line);
        }
    }
}

impl<S: Sys> Platform for AuroraPlatform<S> {
    fn spawn(&mut self, unit: &Unit) -> Result<Pid, SpawnError> {
        let name = program(&unit.exec).ok_or(SpawnError { reason: "exec is not a /bin program" })?;
        self.sys.spawn(name).map_err(|reason| SpawnError { reason })
    }
    fn kill(&mut self, pid: Pid) {
        self.sys.kill(pid)
    }
    fn now_ms(&self) -> u64 {
        self.sys.now_ms()
    }
    fn wall_s(&self) -> Option<u64> {
        self.sys.wall_s()
    }
    fn connect(&mut self, client: Pid, endpoint: &str, owner: Pid) {
        // The owner hears first, so the client's first message is expected.
        self.say(owner, &format!("client {} {}", endpoint, client));
        self.say(client, &format!("granted {} {}", endpoint, owner));
    }
    fn refuse(&mut self, client: Pid, endpoint: &str, reason: DenyReason) {
        self.say(client, &format!("refused {} {}", endpoint, deny_text(reason)));
    }
}

/// Adds a unit file read from disk to `units` if it parses, does not reuse a name, passes `check` and keeps the
/// dependency graph sound. Ok is the new unit's name; Err says why the file was left out (the others still run).
pub fn admit(units: &mut Vec<Unit>, src: &str) -> Result<String, String> {
    let u = crate::unit::parse(src).map_err(|e| format!("{}", e))?;
    if units.iter().any(|b| b.name == u.name) {
        return Err(format!("a unit named {} is already loaded", u.name));
    }
    units.push(u);
    let bad = check(units);
    let graph = crate::graph::Graph::build(units);
    if !bad.is_empty() || graph.is_err() {
        let u = units.pop().unwrap();
        return Err(match graph { Err(e) => format!("{}: {:?}", u.name, e), Ok(_) => bad.join("; ") });
    }
    Ok(units.last().unwrap().name.clone())
}

/// A unit with a process (starting, running or being stopped).
fn live(s: State) -> bool {
    matches!(s, State::Starting { .. } | State::Running { .. } | State::Stopping { .. })
}

/// Converts an Aurora exit code (64-bit, negative for faults and kills).
pub fn exit_code(code: i64) -> i32 {
    code.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

/// Init on Aurora: the supervisor, its platform, and a log of state changes.
pub struct Init<S: Sys> {
    pub sup: Supervisor,
    pub plat: AuroraPlatform<S>,
    seen: Vec<State>,
    /// Units to start again once their `restart` stop has finished.
    restarts: Vec<String>,
    /// Shutting down: no unit starts again; init exits when all have stopped.
    stopping: bool,
}

impl<S: Sys> Init<S> {
    /// Validates the units for Aurora and builds the dependency graph.
    pub fn new(units: Vec<Unit>, sys: S) -> Result<Self, Vec<String>> {
        let bad = check(&units);
        if !bad.is_empty() {
            return Err(bad);
        }
        let sup = Supervisor::new(units).map_err(|e| alloc::vec![format!("units: {:?}", e)])?;
        let seen = sup.states();
        Ok(Init { sup, plat: AuroraPlatform { sys }, seen, restarts: Vec::new(), stopping: false })
    }

    /// Starts everything the dependencies allow.
    pub fn boot(&mut self) {
        let waves: Vec<String> = self
            .sup
            .graph()
            .waves()
            .iter()
            .map(|w| w.iter().map(|&i| self.sup.name(i)).collect::<Vec<_>>().join(" "))
            .collect();
        let line = format!("initd: {} units, start order: {}", self.sup.len(), waves.join(" | "));
        self.plat.sys.log(&line);
        self.sup.boot(&mut self.plat);
        self.journal();
        let table = self.table();
        self.plat.sys.report(&table);
    }

    /// Is `pid` a process init started and still tracks?
    fn supervises(&self, pid: Pid) -> bool {
        (0..self.sup.len()).any(|i| self.sup.pid_of(self.sup.name(i)) == Some(pid))
    }

    /// Handles one message from `from`.
    pub fn message(&mut self, from: Pid, msg: &[u8]) {
        let Some(req) = decode(msg) else {
            let line = format!("initd: ignored a malformed message from pid {}", from);
            self.plat.sys.log(&line);
            return;
        };
        if req.is_admin() && self.supervises(from) {
            let line = format!("initd: refused {:?} from service pid {} (services cannot control init)", req, from);
            self.plat.sys.log(&line);
            return;
        }
        if req.is_kernel() && from != 0 {
            let line = format!("initd: refused {:?} from pid {} (only the kernel may ask)", req, from);
            self.plat.sys.log(&line);
            return;
        }
        if self.stopping && !matches!(req, Request::Status | Request::ChildExit) {
            return;
        }
        let ev = match req {
            // Exits are collected at the top of the next step.
            Request::ChildExit => return,
            Request::Shutdown => {
                self.begin_shutdown();
                return;
            }
            Request::Restart(n) => {
                if self.sup.graph().index_of(n).is_none() {
                    return;
                }
                self.restarts.retain(|r| r != n);
                self.restarts.push(n.to_string());
                Event::Stop { name: n.to_string() }
            }
            Request::Version => {
                self.plat.say(from, &format!("svc {}", SVC_VERSION));
                return;
            }
            Request::Ready => Event::Ready { pid: from },
            Request::Connect(e) => Event::Connect { client: from, endpoint: e.to_string() },
            Request::Start(n) => Event::Start { name: n.to_string() },
            Request::Stop(n) => Event::Stop { name: n.to_string() },
            Request::Activate(e) => Event::Activate { endpoint: e.to_string() },
            Request::Status => {
                for l in self.status() {
                    self.plat.sys.log(&l);
                }
                return;
            }
        };
        self.sup.handle(ev, &mut self.plat);
        self.sup.tick(&mut self.plat);
        self.journal();
    }

    /// Shutdown has finished: every unit is stopped (the caller should exit).
    pub fn finished(&self) -> bool {
        self.stopping && self.sup.states().iter().all(|s| !live(*s))
    }

    fn begin_shutdown(&mut self) {
        self.stopping = true;
        self.restarts.clear();
        self.plat.sys.log("initd: shutdown requested: stopping units, dependents first");
        // Units without a process are simply marked stopped, so nothing starts again.
        for i in 0..self.sup.len() {
            let st = self.sup.states()[i];
            if !live(st) && !matches!(st, State::Stopped | State::Done | State::Failed) {
                let name = self.sup.name(i).to_string();
                self.sup.handle(Event::Stop { name }, &mut self.plat);
            }
        }
        self.stop_leaves();
        self.journal();
    }

    /// Stops every running unit that no running unit depends on (reverse dependency order).
    fn stop_leaves(&mut self) {
        let states = self.sup.states();
        let g = self.sup.graph();
        let n = self.sup.len();
        let leaves: Vec<String> = (0..n)
            .filter(|&i| matches!(states[i], State::Running { .. } | State::Starting { .. }))
            .filter(|&i| {
                !(0..n).any(|j| {
                    j != i
                        && live(states[j])
                        && (g.requires(j).contains(&i) || g.wants(j).contains(&i) || g.after(j).contains(&i))
                })
            })
            .map(|i| self.sup.name(i).to_string())
            .collect();
        for name in leaves {
            let line = format!("initd: shutdown: stopping {}", name);
            self.plat.sys.log(&line);
            self.sup.handle(Event::Stop { name }, &mut self.plat);
        }
    }

    /// Collects exits, fires due restarts and deadlines, then waits for one
    /// message or until the next deadline (at most [`POLL_MS`]).
    pub fn step(&mut self) {
        while let Some((pid, code)) = self.plat.sys.reap() {
            self.sup.handle(Event::Exited { pid, code: exit_code(code) }, &mut self.plat);
        }
        if self.stopping {
            self.stop_leaves();
        } else {
            // A `restart` starts the unit again once its old process is gone.
            let ready: Vec<String> =
                self.restarts.iter().filter(|n| self.sup.state_of(n) == Some(State::Stopped)).cloned().collect();
            for name in ready {
                self.restarts.retain(|r| *r != name);
                self.sup.handle(Event::Start { name }, &mut self.plat);
            }
            self.sup.tick(&mut self.plat);
        }
        self.journal();
        if self.finished() {
            return;
        }
        let now = self.plat.sys.now_ms();
        let timeout = self.sup.next_wakeup().map_or(POLL_MS, |t| t.saturating_sub(now).min(POLL_MS));
        let mut buf = [0u8; MSG_MAX];
        if let Some((from, n)) = self.plat.sys.recv(&mut buf, timeout) {
            self.message(from, &buf[..n.min(MSG_MAX)]);
        }
    }

    /// One line per unit, then overall health.
    pub fn status(&self) -> Vec<String> {
        let mut v: Vec<String> = (0..self.sup.len())
            .map(|i| {
                let n = self.sup.name(i);
                format!("initd: {:<10} {}", n, self.sup.state_of(n).map(|s| s.to_string()).unwrap_or_default())
            })
            .collect();
        v.push(match self.sup.health() {
            Health::Healthy => String::from("initd: health ok"),
            Health::Degraded(bad) => format!("initd: health degraded: {}", bad.join(", ")),
        });
        v
    }

    /// Logs every unit whose state changed since the last call (the service log).
    fn journal(&mut self) {
        let mut changed = false;
        let now = self.sup.states();
        let at = self.plat.sys.now_ms();
        for i in 0..now.len() {
            let (old, new) = (self.seen[i], now[i]);
            // Backoff deadlines and start times move without a real change.
            let same = match (old, new) {
                (State::Backoff { .. }, State::Backoff { .. }) => true,
                (State::Running { pid: a, .. }, State::Running { pid: b, .. }) => a == b,
                (State::Starting { pid: a, .. }, State::Starting { pid: b, .. }) => a == b,
                (a, b) => a == b,
            };
            if !same {
                let line = format!("initd: [{} ms] {}: {} -> {}", at, self.sup.name(i), old, new);
                self.plat.sys.log(&line);
                changed = true;
            }
        }
        self.seen = now;
        if changed {
            let table = self.table();
            self.plat.sys.report(&table);
        }
    }

    /// The unit table for `services`: one line per unit, then health, cut to [`REPORT_MAX`].
    pub fn table(&self) -> String {
        let mut t = String::new();
        for i in 0..self.sup.len() {
            let n = self.sup.name(i);
            let st = self.sup.state_of(n).map(|s| s.to_string()).unwrap_or_default();
            let line = format!("{:<12} {}\n", n, st);
            if t.len() + line.len() > REPORT_MAX - 64 {
                t.push_str("...\n");
                break;
            }
            t.push_str(&line);
        }
        t.push_str(&match self.sup.health() {
            Health::Healthy => String::from("health ok"),
            Health::Degraded(bad) => format!("health degraded: {}", bad.join(", ")),
        });
        if self.stopping {
            t.push_str(" (shutting down)");
        }
        t.truncate(REPORT_MAX);
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unit::parse;
    use alloc::collections::VecDeque;
    use alloc::vec;

    #[derive(Default)]
    struct Fake {
        now: u64,
        next: Pid,
        spawned: Vec<(String, Pid)>,
        killed: Vec<Pid>,
        sent: Vec<(Pid, String)>,
        exits: VecDeque<(Pid, i64)>,
        inbox: VecDeque<(Pid, Vec<u8>)>,
        log: Vec<String>,
        full: bool,
        reports: Vec<String>,
    }
    impl Sys for Fake {
        fn spawn(&mut self, program: &str) -> Result<Pid, &'static str> {
            if self.spawned.len() >= MAX_CHILDREN {
                return Err("try again");
            }
            self.next += 1;
            self.spawned.push((program.to_string(), self.next + 100));
            Ok(self.next + 100)
        }
        fn kill(&mut self, pid: Pid) {
            self.killed.push(pid);
        }
        fn now_ms(&self) -> u64 {
            self.now
        }
        fn send(&mut self, to: Pid, msg: &[u8]) -> bool {
            self.sent.push((to, String::from_utf8(msg.to_vec()).unwrap()));
            !self.full
        }
        fn reap(&mut self) -> Option<(Pid, i64)> {
            self.exits.pop_front()
        }
        fn recv(&mut self, buf: &mut [u8], _timeout_ms: u64) -> Option<(Pid, usize)> {
            let (from, m) = self.inbox.pop_front()?;
            buf[..m.len()].copy_from_slice(&m);
            Some((from, m.len()))
        }
        fn log(&mut self, line: &str) {
            self.log.push(line.to_string());
        }
        fn report(&mut self, table: &str) {
            assert!(table.len() <= REPORT_MAX);
            self.reports.push(table.to_string());
        }
    }

    fn units(srcs: &[&str]) -> Vec<Unit> {
        srcs.iter().map(|s| parse(s).unwrap()).collect()
    }
    fn pid(init: &Init<Fake>, name: &str) -> Pid {
        init.sup.pid_of(name).unwrap()
    }
    const ECHOD: &str = "[service]\nname = \"echod\"\nexec = \"/bin/echod\"\nready = \"notify\"\n[activation]\non_demand = true\nendpoints = [\"echo\"]\n";
    const CLIENT: &str = "[service]\nname = \"client\"\nexec = \"echoc\"\n[caps]\ngrant = [\"ipc:echo\"]\n";
    const NOSY: &str = "[service]\nname = \"nosy\"\nexec = \"echoc\"\n";

    #[test]
    fn program_names() {
        assert_eq!(program("echod"), Some("echod"));
        assert_eq!(program("/bin/echod"), Some("echod"));
        assert_eq!(program("/sys/echod"), None);
        assert_eq!(program(""), None);
        assert_eq!(program("a b"), None);
    }

    #[test]
    fn disk_units_are_admitted_only_when_sound() {
        let mut units = vec![parse(ECHOD).unwrap()];
        assert_eq!(admit(&mut units, "[service]\nname = 'extra'\nexec = 'hello'\n[deps]\nafter = ['echod']\n"), Ok("extra".into()));
        assert!(admit(&mut units, ECHOD).unwrap_err().contains("already loaded"));
        assert!(admit(&mut units, "[service]\nname = \"x\"\n").is_err());
        assert!(admit(&mut units, "[service]\nname = \"y\"\nexec = \"/usr/bin/y\"\n").is_err());
        assert!(admit(&mut units, "[service]\nname = \"z\"\nexec = \"hello\"\n[deps]\nrequires = [\"nobody\"]\n").is_err());
        assert_eq!(units.len(), 2);
    }

    #[test]
    fn check_refuses_what_aurora_cannot_do() {
        let mut u = Unit::new("netd", "/sys/services/netd");
        u.args = vec!["--quiet".into()];
        u.caps = vec!["ipc:devmgr".into(), "mem:dma:nic0".into()];
        u.scope = Scope::User;
        u.endpoints = vec!["has space".into()];
        let bad = check(&[u]);
        assert_eq!(bad.len(), 5, "{:?}", bad);
        assert!(bad.iter().any(|b| b.contains("mem:dma:nic0")));
        assert!(!bad.iter().any(|b| b.contains("ipc:devmgr")));
        assert!(check(&units(&[ECHOD, CLIENT])).is_empty());
        assert!(Init::new(vec![Unit::new("x", "/sys/x")], Fake::default()).is_err());
    }

    #[test]
    fn protocol_round_trips() {
        assert_eq!(decode(b"ready"), Some(Request::Ready));
        assert_eq!(decode(b" connect echo\n"), Some(Request::Connect("echo")));
        assert_eq!(decode(b"stop flaky"), Some(Request::Stop("flaky")));
        assert_eq!(decode(b"status"), Some(Request::Status));
        assert_eq!(decode(b"version"), Some(Request::Version));
        assert_eq!(decode(b"version 2"), None);
        assert!(!Request::Version.is_admin());
        assert_eq!(decode(b"ready now"), None);
        assert_eq!(decode(b"connect"), None);
        assert_eq!(decode(b"connect a b"), None);
        assert_eq!(decode(&[0xff, 0xfe]), None);
        assert_eq!(parse_reply(b"granted echo 12"), Some(Reply::Granted { endpoint: "echo", owner: 12 }));
        assert_eq!(parse_reply(b"refused echo not-permitted"), Some(Reply::Refused { endpoint: "echo", reason: "not-permitted" }));
        assert_eq!(parse_reply(b"client echo 7"), Some(Reply::Client { endpoint: "echo", client: 7 }));
        assert_eq!(parse_reply(b"granted echo x"), None);
        assert_eq!(parse_reply(b"granted echo 1 2"), None);
        let longest = format!("refused {} not-permitted", "e".repeat(ENDPOINT_MAX));
        assert!(longest.len() <= MSG_MAX);
    }

    #[test]
    fn on_demand_connection_is_an_introduction() {
        let mut init = Init::new(units(&[ECHOD, CLIENT]), Fake::default()).unwrap();
        init.boot();
        assert_eq!(init.sup.state_of("echod"), Some(State::Idle));
        let client = pid(&init, "client");
        init.plat.sys.inbox.push_back((client, b"connect echo".to_vec()));
        init.step();
        // The request activated echod, which is starting until it reports ready.
        let owner = pid(&init, "echod");
        assert!(init.plat.sys.sent.is_empty());
        init.plat.sys.inbox.push_back((owner, b"ready".to_vec()));
        init.step();
        assert_eq!(
            init.plat.sys.sent,
            vec![(owner, format!("client echo {}", client)), (client, format!("granted echo {}", owner))]
        );
        assert!(init.plat.sys.log.iter().any(|l| l.contains("echod: starting") && l.contains("-> running")), "{:?}", init.plat.sys.log);
    }

    #[test]
    fn anyone_may_ask_the_protocol_version() {
        let mut init = Init::new(units(&[ECHOD, NOSY]), Fake::default()).unwrap();
        init.boot();
        let nosy = pid(&init, "nosy");
        init.message(nosy, b"version");
        init.message(4242, b"version");
        assert_eq!(init.plat.sys.sent, vec![(nosy, format!("svc {}", SVC_VERSION)), (4242, format!("svc {}", SVC_VERSION))]);
    }

    #[test]
    fn client_without_capability_is_refused() {
        let mut init = Init::new(units(&[ECHOD, NOSY]), Fake::default()).unwrap();
        init.boot();
        let nosy = pid(&init, "nosy");
        init.message(nosy, b"connect echo");
        assert_eq!(init.plat.sys.sent, vec![(nosy, String::from("refused echo not-permitted"))]);
        assert_eq!(init.sup.state_of("echod"), Some(State::Idle));
    }

    #[test]
    fn readiness_cannot_be_claimed_for_another_process() {
        let mut init = Init::new(units(&[ECHOD, CLIENT]), Fake::default()).unwrap();
        init.boot();
        init.message(pid(&init, "client"), b"connect echo");
        // The client says "ready": the kernel stamps its own pid, so echod stays starting.
        init.message(pid(&init, "client"), b"ready");
        assert!(matches!(init.sup.state_of("echod"), Some(State::Starting { .. })));
    }

    #[test]
    fn services_cannot_control_init_but_others_can() {
        let mut init = Init::new(units(&[CLIENT, NOSY]), Fake::default()).unwrap();
        init.boot();
        let nosy = pid(&init, "nosy");
        init.message(nosy, b"stop client");
        assert!(matches!(init.sup.state_of("client"), Some(State::Running { .. })));
        assert!(init.plat.sys.log.iter().any(|l| l.contains("services cannot control init")));
        let (admin, client) = (9, pid(&init, "client"));
        init.message(admin, b"stop client");
        assert_eq!(init.plat.sys.killed, vec![client]);
        init.plat.sys.log.clear();
        init.message(admin, b"status");
        assert!(init.plat.sys.log.iter().any(|l| l.contains("client") && l.contains("stopping")), "{:?}", init.plat.sys.log);
        assert!(init.plat.sys.log.last().unwrap().contains("health"));
    }

    #[test]
    fn crash_loop_fails_and_blocks_dependents() {
        let flaky = "[service]\nname = \"flaky\"\nexec = \"crash\"\n[restart]\nmax = 1\nbase_ms = 100\nbackoff = \"fixed\"\n";
        let waiter = "[service]\nname = \"waiter\"\nexec = \"msgwait\"\n[deps]\nrequires = [\"flaky\"]\n";
        let mut init = Init::new(units(&[flaky, waiter]), Fake::default()).unwrap();
        init.boot();
        let w = pid(&init, "waiter");
        let first = pid(&init, "flaky");
        init.plat.sys.exits.push_back((first, -11));
        init.step();
        assert!(matches!(init.sup.state_of("flaky"), Some(State::Backoff { .. })));
        assert!(matches!(init.sup.state_of("waiter"), Some(State::Running { .. })), "a crash does not cascade");
        init.plat.sys.now = 200;
        init.step();
        let second = pid(&init, "flaky");
        assert_ne!(first, second);
        init.plat.sys.exits.push_back((second, -11));
        init.step();
        assert_eq!(init.sup.state_of("flaky"), Some(State::Failed));
        assert_eq!(init.plat.sys.killed, vec![w]);
        init.plat.sys.exits.push_back((w, -9));
        init.step();
        assert_eq!(init.sup.state_of("waiter"), Some(State::Blocked));
        assert_eq!(init.sup.health(), Health::Degraded(vec!["flaky".into(), "waiter".into()]));
    }

    #[test]
    fn spawn_refusal_counts_as_a_failed_start() {
        let srcs: Vec<String> = (0..MAX_CHILDREN + 1).map(|i| format!("[service]\nname = \"s{}\"\nexec = \"spin\"\n", i)).collect();
        let us: Vec<Unit> = srcs.iter().map(|s| parse(s).unwrap()).collect();
        let mut init = Init::new(us, Fake::default()).unwrap();
        init.boot();
        let running = init.sup.states().iter().filter(|s| matches!(s, State::Running { .. })).count();
        assert_eq!(running, MAX_CHILDREN);
        assert!(init.sup.states().iter().any(|s| matches!(s, State::Backoff { .. } | State::Failed)));
    }

    #[test]
    fn undeliverable_messages_are_logged() {
        let mut init = Init::new(units(&[ECHOD, NOSY]), Fake::default()).unwrap();
        init.boot();
        init.plat.sys.full = true;
        init.message(pid(&init, "nosy"), b"connect echo");
        assert!(init.plat.sys.log.iter().any(|l| l.contains("could not deliver")));
    }

    #[test]
    fn kernel_only_requests() {
        assert_eq!(decode(b"shutdown"), Some(Request::Shutdown));
        assert_eq!(decode(b"exit 12"), Some(Request::ChildExit));
        assert_eq!(decode(b"exit x"), None);
        assert_eq!(decode(b"restart echod"), Some(Request::Restart("echod")));
        let mut init = Init::new(units(&[CLIENT]), Fake::default()).unwrap();
        init.boot();
        // An admin tool (not the kernel) cannot shut init down.
        init.message(9, b"shutdown");
        assert!(!init.finished() && !init.stopping);
        assert!(init.plat.sys.log.iter().any(|l| l.contains("only the kernel")));
    }

    #[test]
    fn report_follows_every_change() {
        let mut init = Init::new(units(&[ECHOD, CLIENT]), Fake::default()).unwrap();
        init.boot();
        let first = init.plat.sys.reports.last().unwrap().clone();
        assert!(first.contains("echod") && first.contains("idle") && first.ends_with("health ok"), "{}", first);
        init.message(pid(&init, "client"), b"connect echo");
        assert!(init.plat.sys.reports.last().unwrap().contains("starting"));
    }

    #[test]
    fn restart_stops_then_starts_again() {
        let mut init = Init::new(units(&[CLIENT]), Fake::default()).unwrap();
        init.boot();
        let old = pid(&init, "client");
        init.message(0, b"restart client");
        assert_eq!(init.plat.sys.killed, vec![old]);
        init.plat.sys.exits.push_back((old, -9));
        init.step();
        let new = pid(&init, "client");
        assert_ne!(old, new);
        assert!(matches!(init.sup.state_of("client"), Some(State::Running { .. })));
    }

    #[test]
    fn shutdown_stops_dependents_first_then_finishes() {
        let base = "[service]\nname = \"base\"\nexec = \"spin\"\n";
        let mid = "[service]\nname = \"mid\"\nexec = \"spin\"\n[deps]\nrequires = [\"base\"]\n";
        let top = "[service]\nname = \"top\"\nexec = \"spin\"\n[deps]\nafter = [\"mid\"]\n";
        let mut init = Init::new(units(&[base, mid, top]), Fake::default()).unwrap();
        init.boot();
        let (b, m, t) = (pid(&init, "base"), pid(&init, "mid"), pid(&init, "top"));
        init.message(0, b"shutdown");
        assert_eq!(init.plat.sys.killed, vec![t], "only the unit nothing depends on goes first");
        init.plat.sys.exits.push_back((t, -9));
        init.step();
        assert_eq!(init.plat.sys.killed, vec![t, m]);
        init.plat.sys.exits.push_back((m, -9));
        init.step();
        assert_eq!(init.plat.sys.killed, vec![t, m, b]);
        assert!(!init.finished());
        init.plat.sys.exits.push_back((b, -9));
        init.step();
        assert!(init.finished());
        // Nothing starts again while stopping, and later requests are ignored.
        init.message(9, b"start base");
        assert!(init.finished());
        assert!(init.plat.sys.reports.last().unwrap().ends_with("(shutting down)"));
    }

    #[test]
    fn exit_codes_clamp() {
        assert_eq!(exit_code(-11), -11);
        assert_eq!(exit_code(i64::MIN), i32::MIN);
        assert_eq!(exit_code(1 << 40), i32::MAX);
    }
}
