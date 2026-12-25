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

use crate::calendar::{stamp, zone_name};
use crate::platform::{DenyReason, Event, Pid, Platform, SpawnError};
use crate::supervisor::{Health, State, Supervisor, STASH_MAX};
use crate::unit::{Limits, Scope, Unit};

/// Children init may have at once on Aurora (`sysabi::INIT_MAX_CHILDREN`; other processes get 8).
pub const MAX_CHILDREN: usize = 24;
/// Largest message payload (`sysabi::MSG_MAX`).
pub const MSG_MAX: usize = 120;
/// Longest endpoint name, so every protocol message fits in [`MSG_MAX`].
pub const ENDPOINT_MAX: usize = 64;
/// Most bytes of a unit's `args` (the kernel takes up to 4096 for arguments and environment).
pub const ARGS_MAX: usize = 1024;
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

/// Reasons a set of system units cannot run on Aurora as written. Empty means fine.
pub fn check(units: &[Unit]) -> Vec<String> {
    check_scope(units, Scope::System)
}

/// The same for the manager of `scope`: initd runs system units; agentd, the per-user manager, runs the units in
/// a person's `~/Library/LaunchAgents` as that person.
pub fn check_scope(units: &[Unit], scope: Scope) -> Vec<String> {
    let mut bad = Vec::new();
    for u in units {
        if program(&u.exec).is_none() {
            bad.push(format!("{}: exec \"{}\" is not a program in /bin", u.name, u.exec));
        }
        if u.args.iter().any(|a| a.is_empty() || a.contains('\0')) || u.args.iter().map(|a| a.len() + 1).sum::<usize>() > ARGS_MAX {
            bad.push(format!("{}: args must be non-empty, without NUL, {} bytes in all at most", u.name, ARGS_MAX));
        }
        if u.scope != scope {
            bad.push(match scope {
                Scope::System => format!("{}: scope \"user\" units belong in ~/Library/LaunchAgents, run by agentd", u.name),
                Scope::User => format!("{}: scope \"system\" units belong in /Library/LaunchDaemons, run by initd", u.name),
            });
        }
        if u.limits.calls.as_ref().is_some_and(|c| !c.iter().any(|g| g == "ipc")) {
            bad.push(format!("{}: [limits] calls must keep \"ipc\": a service talks to init by message", u.name));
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
    /// A service answers init's `ping` (its `[health]` check).
    Pong,
    /// `stash <key> [value]`: a service saves (or, without a value, deletes) an entry of its restart-safe state.
    Stash(&'a str, &'a str),
    /// `restore <n>`: a service asks for entry `n` of its saved state; init answers `stash <n> <key> <value>`, or
    /// `stash-end <count>` past the last one.
    Restore(usize),
    /// Kernel only: stop everything and exit.
    Shutdown,
    /// Kernel only: person `uid` signed in, so their service manager (agentd) runs from now on; or their session ended.
    Session(u32),
    SessionEnd(u32),
    /// Kernel only: a child ended (the pid is informative; init reaps any).
    ChildExit,
}

impl Request<'_> {
    /// Requests only a process outside init's supervision may make.
    pub fn is_admin(&self) -> bool {
        !matches!(self, Request::Ready | Request::Connect(_) | Request::Version | Request::Pong | Request::Stash(..) | Request::Restore(_))
    }
    /// Requests only a supervised service may make (they concern its own unit).
    pub fn is_service(&self) -> bool {
        matches!(self, Request::Ready | Request::Connect(_) | Request::Pong | Request::Stash(..) | Request::Restore(_))
    }
    /// Requests only the kernel (pid 0) may make.
    pub fn is_kernel(&self) -> bool {
        matches!(self, Request::Shutdown | Request::ChildExit | Request::Session(_) | Request::SessionEnd(_))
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
        "session" => arg.parse().ok().map(Request::Session),
        "session-end" => arg.parse().ok().map(Request::SessionEnd),
        "pong" if arg.is_empty() => Some(Request::Pong),
        "stash" if !arg.is_empty() => {
            let (k, v) = arg.split_once(' ').unwrap_or((arg, ""));
            Some(Request::Stash(k, v.trim()))
        }
        "restore" => arg.parse::<usize>().ok().map(Request::Restore),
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
    /// How many seconds the machine's time zone is ahead of UTC; `None` until configd told the system.
    fn zone_s(&self) -> Option<i64> { Some(0) }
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
    /// Publish the per-unit details (at most [`DETAIL_MAX`] bytes) for `services status <unit>`.
    fn detail(&mut self, _text: &str) {}
    /// Keep the marks of the jobs that catch up ([`Supervisor::marks`]) across restarts of the machine.
    fn store_marks(&mut self, _marks: &str) {}
    /// Keep the services' saved state (at most [`KEEP_MAX`] bytes) for the manager that comes after this one.
    fn keep(&mut self, _state: &[u8]) {}
    /// Start a `/bin` program with arguments and, if `stopped`, stopped, so its limits can be set before it runs.
    fn spawn_full(&mut self, program: &str, args: &[String], stopped: bool) -> Result<Pid, &'static str> {
        if args.is_empty() && !stopped { self.spawn(program) } else { Err("arguments and stopped starts are not supported") }
    }
    /// Lower a limit of a child (`LIMIT_*` kinds); `Err` carries the kernel's reason.
    fn limit(&mut self, _pid: Pid, _kind: u64, _value: u64) -> Result<(), &'static str> { Ok(()) }
    /// Let a child started stopped run.
    fn resume(&mut self, _pid: Pid) {}
}

/// Largest detail text the kernel keeps (`sysabi::SVC_DETAIL_MAX`).
pub const DETAIL_MAX: usize = 16384;
/// Most saved state the kernel keeps (`sysabi::SVC_KEEP_MAX`).
pub const KEEP_MAX: usize = 32768;

/// The kernel's `limit` kinds and call groups (`sysabi::LIMIT_*`, `sysabi::ALLOW_*`), mirrored here because this
/// crate does not depend on the ABI crate; the userland test checks they agree.
pub const LIMIT_CPU: u64 = 1;
pub const LIMIT_MEMORY: u64 = 2;
pub const LIMIT_CALLS: u64 = 3;
pub fn call_group_bits(groups: &[String]) -> u32 {
    groups.iter().map(|g| match g.as_str() {
        "console" => 1 << 0,
        "memory" => 1 << 1,
        "files" => 1 << 2,
        "proc" => 1 << 3,
        "signal" => 1 << 4,
        "ipc" => 1 << 5,
        "socket" => 1 << 6,
        "net" => 1 << 9,
        _ => 0,
    }).fold(0, |a, b| a | b)
}

/// The `limit` calls a unit's `[limits]` section turns into: (kind, value).
pub fn limit_calls(l: &Limits) -> Vec<(u64, u64)> {
    let mut v = Vec::new();
    if let Some(c) = l.cpu_s { v.push((LIMIT_CPU, c)); }
    if let Some(m) = l.memory_mb { v.push((LIMIT_MEMORY, m * 256)); }
    if let Some(c) = &l.calls { v.push((LIMIT_CALLS, call_group_bits(c) as u64)); }
    v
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
        if unit.limits.is_empty() && unit.args.is_empty() {
            return self.sys.spawn(name).map_err(|reason| SpawnError { reason });
        }
        let stopped = !unit.limits.is_empty();
        let pid = self.sys.spawn_full(name, &unit.args, stopped).map_err(|reason| SpawnError { reason })?;
        if !stopped {
            return Ok(pid);
        }
        // Limits are in place before the first instruction: started stopped, limited, then let go.
        for (kind, value) in limit_calls(&unit.limits) {
            if let Err(reason) = self.sys.limit(pid, kind, value) {
                self.sys.kill(pid);
                let line = format!("initd: {}: could not set its limits ({}); not started", unit.name, reason);
                self.sys.log(&line);
                return Err(SpawnError { reason });
            }
        }
        self.sys.resume(pid);
        Ok(pid)
    }
    fn ping(&mut self, pid: Pid) {
        self.say(pid, "ping");
    }
    fn ask_stop(&mut self, pid: Pid) {
        self.say(pid, "stop");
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
    fn zone_s(&self) -> Option<i64> {
        self.sys.zone_s()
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
    admit_scoped(units, src, Scope::System)
}

/// [`admit`] for the manager of `scope`. Units read by agentd are user units whatever they say.
pub fn admit_scoped(units: &mut Vec<Unit>, src: &str, scope: Scope) -> Result<String, String> {
    let mut u = crate::unit::parse(src).map_err(|e| format!("{}", e))?;
    if scope == Scope::User {
        u.scope = Scope::User;
    }
    if units.iter().any(|b| b.name == u.name) {
        return Err(format!("a unit named {} is already loaded", u.name));
    }
    units.push(u);
    let bad = check_scope(units, scope);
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
    /// The people signed in, each with their own service manager (agentd).
    people: Vec<Person>,
    /// Shutting down: no unit starts again; init exits when all have stopped.
    stopping: bool,
}

/// Someone signed in and their agentd, which init keeps running. It is no unit: the kernel starts it under the
/// person's account, and it outlives a reload of init (the next init hears of the person when it ends).
struct Person {
    uid: u32,
    pid: Option<Pid>,
    /// When it is started (again).
    due: Option<u64>,
    /// When it ended by itself lately.
    failed: Vec<u64>,
}

/// An agentd that ends this often within [`AGENT_WINDOW_MS`] stays stopped until the next sign-in.
const AGENT_FAILS: usize = 5;
const AGENT_WINDOW_MS: u64 = 60_000;
/// The wait before it is started again: doubled each time.
const AGENT_BACKOFF_MS: u64 = 500;

impl<S: Sys> Init<S> {
    /// Validates the units for Aurora and builds the dependency graph.
    pub fn new(units: Vec<Unit>, sys: S) -> Result<Self, Vec<String>> {
        Self::new_scoped(units, sys, Scope::System)
    }

    /// The same for the manager of `scope` (see [`check_scope`]).
    pub fn new_scoped(units: Vec<Unit>, sys: S, scope: Scope) -> Result<Self, Vec<String>> {
        let bad = check_scope(&units, scope);
        if !bad.is_empty() {
            return Err(bad);
        }
        let sup = Supervisor::new(units).map_err(|e| alloc::vec![format!("units: {:?}", e)])?;
        let seen = sup.states();
        Ok(Init { sup, plat: AuroraPlatform { sys }, seen, restarts: Vec::new(), people: Vec::new(), stopping: false })
    }

    /// The services' saved state from the manager before this one ([`Sys::keep`]). Call before [`Init::boot`].
    pub fn restore_saved(&mut self, state: &[u8]) {
        let n = self.sup.load_saved(state);
        if n > 0 {
            self.plat.sys.log(&format!("initd: took over {} saved state entr{} from the initd before", n, if n == 1 { "y" } else { "ies" }));
        }
    }

    /// What [`Sys::store_marks`] kept in the machine's last run. Call before [`Init::boot`].
    pub fn restore_marks(&mut self, marks: &str) { self.sup.load_marks(marks); }

    /// Says which runs were missed and are made up for, and has the marks kept when they changed.
    fn calendar(&mut self) {
        for (i, t) in self.sup.take_missed() {
            let line = format!("initd: {}: missed its run of {}; it runs soon", self.sup.name(i), stamp(t, self.sup.zone()));
            self.plat.sys.log(&line);
        }
        let (marks, changed) = self.sup.marks();
        if changed { self.plat.sys.store_marks(&marks); }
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
        // Also when nothing starts by itself: what there is can be asked about.
        self.publish();
    }

    /// Starts each person's agentd that is due.
    fn agents(&mut self) {
        let now = self.plat.sys.now_ms();
        for k in 0..self.people.len() {
            if self.people[k].due.is_none_or(|t| t > now) {
                continue;
            }
            let uid = self.people[k].uid;
            self.people[k].due = None;
            match self.plat.sys.spawn(&format!("agentd-{}", uid)) {
                Ok(pid) => {
                    self.people[k].pid = Some(pid);
                    self.plat.sys.log(&format!("initd: [{} ms] agentd of uid {}: started (pid {})", now, uid, pid));
                }
                Err(e) => self.agent_failed(k, &format!("not started: {}", e)),
            }
        }
    }

    /// Person `k`'s agentd ended, or did not start: it is due again after a while, unless it fails too often.
    fn agent_failed(&mut self, k: usize, why: &str) {
        let now = self.plat.sys.now_ms();
        let p = &mut self.people[k];
        p.pid = None;
        p.failed.retain(|t| now.saturating_sub(*t) < AGENT_WINDOW_MS);
        p.failed.push(now);
        let wait = AGENT_BACKOFF_MS << (p.failed.len() - 1);
        p.due = (p.failed.len() < AGENT_FAILS).then_some(now + wait);
        let next = if p.due.is_some() { format!("again in {} ms", wait) } else { String::from("failed too often; left stopped until the next sign-in") };
        let line = format!("initd: [{} ms] agentd of uid {}: {}; {}", now, p.uid, why, next);
        self.plat.sys.log(&line);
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
        if req.is_service() && !matches!(req, Request::Ready | Request::Connect(_)) && !self.supervises(from) {
            let line = format!("initd: ignored {:?} from pid {} (not a service init runs)", req, from);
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
            Request::Session(uid) => {
                let now = self.plat.sys.now_ms();
                match self.people.iter_mut().find(|p| p.uid == uid) {
                    Some(p) if p.pid.is_some() => {}
                    Some(p) => (p.due, p.failed) = (Some(now), Vec::new()),
                    None => self.people.push(Person { uid, pid: None, due: Some(now), failed: Vec::new() }),
                }
                self.agents();
                return;
            }
            Request::SessionEnd(uid) => {
                self.people.retain(|p| p.uid != uid);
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
            Request::Pong => Event::Pong { pid: from },
            Request::Stash(k, v) => {
                match self.sup.stash(from, k, v) {
                    Ok(()) => {
                        self.publish();
                        let saved = self.sup.saved(KEEP_MAX);
                        self.plat.sys.keep(&saved);
                    }
                    Err(e) => self.plat.say(from, &format!("stash-refused {} {}", k, e.replace(' ', "-"))),
                }
                return;
            }
            Request::Restore(n) => {
                let reply = match self.sup.restore(from, n) {
                    Some((k, v)) => format!("stash {} {} {}", n, k, v),
                    None => {
                        let count = (0..STASH_MAX).take_while(|&j| self.sup.restore(from, j).is_some()).count();
                        format!("stash-end {}", count)
                    }
                };
                self.plat.say(from, &reply);
                return;
            }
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
            match self.people.iter().position(|p| p.pid == Some(pid)) {
                // It ends well only when its person says so (`agents quit`).
                Some(k) if code == 0 => {
                    self.people[k].pid = None;
                    let line = format!("initd: agentd of uid {}: ended by its person; not started again", self.people[k].uid);
                    self.plat.sys.log(&line);
                }
                Some(k) => self.agent_failed(k, &format!("ended ({})", code)),
                None => self.sup.handle(Event::Exited { pid, code: exit_code(code) }, &mut self.plat),
            }
        }
        if self.stopping {
            // A service that had its grace and is still there is ended.
            self.sup.tick(&mut self.plat);
            self.stop_leaves();
        } else {
            self.agents();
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
        let due = self.people.iter().filter_map(|p| p.due).min();
        let timeout = self.sup.next_wakeup().into_iter().chain(due).min().map_or(POLL_MS, |t| t.saturating_sub(now).min(POLL_MS));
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
        self.calendar();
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
            self.publish();
        }
    }

    /// Publishes the unit table and the per-unit details.
    fn publish(&mut self) {
        let table = self.table();
        self.plat.sys.report(&table);
        let detail = self.details();
        self.plat.sys.detail(&detail);
    }

    /// Everything `services status <unit>` shows, one block per unit starting `unit <name>`, cut to
    /// [`DETAIL_MAX`] at a block boundary.
    pub fn details(&self) -> String {
        let mut out = String::new();
        for i in 0..self.sup.len() {
            let b = self.detail_of(i);
            if out.len() + b.len() > DETAIL_MAX {
                break;
            }
            out.push_str(&b);
        }
        out
    }

    fn detail_of(&self, i: usize) -> String {
        let u = &self.sup.units()[i];
        let n = self.sup.name(i);
        let st = self.sup.states()[i];
        let mut b = format!("unit {}\n", n);
        let looped = if self.sup.looped(i) { " (restart loop: more restarts than the unit allows in its window)" } else { "" };
        b.push_str(&format!("  state     {}{}\n", st, looped));
        b.push_str(&format!("  program   {}\n", program(&u.exec).unwrap_or("?")));
        let (starts, restarts) = self.sup.counts(i);
        b.push_str(&format!("  starts    {} ({} restart(s) after failures); restart {:?}, at most {} in a row, {} per {} s\n",
            starts, restarts, u.restart.policy, u.restart.max, u.restart.loop_max, u.restart.loop_window_ms / 1000));
        let names = |v: &[usize]| if v.is_empty() { String::from("-") } else { v.iter().map(|&d| self.sup.name(d)).collect::<Vec<_>>().join(" ") };
        let g = self.sup.graph();
        b.push_str(&format!("  requires  {}; wants {}; after {}\n", names(g.requires(i)), names(g.wants(i)), names(g.after(i))));
        if let Some(t) = u.timer {
            b.push_str("  timer     ");
            b.push_str(&match (t.calendar, t.every_ms) {
                (Some(c), _) => format!("{} ({}){}{}", c, zone_name(self.sup.zone()), if c.catch_up { ", catches up" } else { "" }, self.sup.due(i).map(|d| format!("; next {}", stamp(d, self.sup.zone()))).unwrap_or_default()),
                (None, 0) => format!("once, after {} s", t.first_ms / 1000),
                (None, e) => format!("every {} s, first after {} s", e / 1000, t.first_ms / 1000),
            });
            b.push('\n');
        }
        if let Some(h) = u.health {
            b.push_str(&format!("  health    ping every {} s, answer within {} ms\n", h.interval_ms / 1000, h.timeout_ms));
        }
        if let Some(g) = u.stop_grace_ms {
            b.push_str(&format!("  stop      asked first, ended after {} ms\n", g));
        }
        if !u.limits.is_empty() {
            let mut l = Vec::new();
            if let Some(c) = u.limits.cpu_s { l.push(format!("cpu {} s", c)); }
            if let Some(m) = u.limits.memory_mb { l.push(format!("memory {} MiB", m)); }
            if let Some(c) = &u.limits.calls { l.push(format!("calls {}", c.join(" "))); }
            b.push_str(&format!("  limits    {}\n", l.join(", ")));
        }
        if !u.endpoints.is_empty() {
            b.push_str(&format!("  serves    {}\n", u.endpoints.join(" ")));
        }
        b.push_str(&format!("  saved     {} state entr{}\n", self.sup.stash_len(i), if self.sup.stash_len(i) == 1 { "y" } else { "ies" }));
        let h = self.sup.history(i);
        if h.is_empty() {
            b.push_str("  exits     none\n");
        }
        for (k, e) in h.iter().rev().enumerate() {
            b.push_str(&format!("  {} [{} ms] {} after {} ms\n", if k == 0 { "exits    " } else { "         " }, e.at, e.reason(), e.ran_ms));
        }
        b
    }

    /// The unit table for `services`: one line per unit, then health, cut to [`REPORT_MAX`].
    pub fn table(&self) -> String {
        let mut t = String::new();
        for i in 0..self.sup.len() {
            let n = self.sup.name(i);
            let st = self.sup.state_of(n).map(|s| s.to_string()).unwrap_or_default();
            let (starts, restarts) = self.sup.counts(i);
            let mut extra = String::new();
            if self.sup.looped(i) { extra.push_str(" (restart loop)"); }
            if restarts > 0 { extra.push_str(&format!(", {} restart(s)", restarts)); }
            if let Some(e) = self.sup.history(i).last().filter(|e| e.code != 0 && starts > 0) { extra.push_str(&format!(", last: {}", e.reason())); }
            let line = format!("{:<12} {}{}\n", n, st, extra);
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
        details: Vec<String>,
        stopped_spawns: Vec<Pid>,
        args: Vec<(Pid, Vec<String>)>,
        limits: Vec<(Pid, u64, u64)>,
        resumed: Vec<Pid>,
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
        fn detail(&mut self, text: &str) {
            assert!(text.len() <= DETAIL_MAX);
            self.details.push(text.to_string());
        }
        fn spawn_full(&mut self, program: &str, args: &[String], stopped: bool) -> Result<Pid, &'static str> {
            let p = self.spawn(program)?;
            if stopped { self.stopped_spawns.push(p); }
            self.args.push((p, args.to_vec()));
            Ok(p)
        }
        fn limit(&mut self, pid: Pid, kind: u64, value: u64) -> Result<(), &'static str> {
            self.limits.push((pid, kind, value));
            Ok(())
        }
        fn resume(&mut self, pid: Pid) {
            self.resumed.push(pid);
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
        u.args = vec!["".into()];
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
    fn each_person_has_an_agentd_that_is_started_again() {
        let mut init = Init::new(units(&[NOSY]), Fake::default()).unwrap();
        init.boot();
        let starts = |i: &Init<Fake>| i.plat.sys.spawned.iter().filter(|s| s.0.starts_with("agentd")).cloned().collect::<Vec<_>>();
        init.message(4242, b"session 1001");
        assert!(starts(&init).is_empty(), "only the kernel says who signed in");
        init.message(0, b"session 1001");
        init.message(0, b"session 1002");
        init.message(0, b"session 1001");
        let s = starts(&init);
        assert_eq!(s.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["agentd-1001", "agentd-1002"]);
        // One crashes: it is back after half a second, not sooner. The other quit, and stays away.
        init.plat.sys.exits.extend([(s[0].1, -11), (s[1].1, 0)]);
        init.step();
        assert_eq!(starts(&init).len(), 2);
        init.plat.sys.now = 500;
        init.step();
        assert_eq!(starts(&init).last().unwrap().0, "agentd-1001");
        // It keeps crashing: given up, until its person signs in again.
        for _ in 0..8 {
            if let Some(p) = init.people[0].pid { init.plat.sys.exits.push_back((p, -11)); }
            init.step();
            init.plat.sys.now += 5_000;
            init.step();
        }
        let n = starts(&init).len();
        assert_eq!((n, init.people[0].pid, init.people[0].due), (2 + 4, None, None));
        init.message(0, b"session 1001");
        assert_eq!(starts(&init).len(), n + 1);
        // The session is over: its end is no failure.
        init.message(0, b"session-end 1001");
        let p = starts(&init).last().unwrap().1;
        init.plat.sys.exits.push_back((p, -9));
        init.plat.sys.now += 60_000;
        init.step();
        assert_eq!(starts(&init).len(), n + 1);
        // Init stops without waiting for them: they outlive a reload.
        init.message(0, b"session 1003");
        let nosy = pid(&init, "nosy");
        init.message(0, b"shutdown");
        init.plat.sys.exits.push_back((nosy, -9));
        init.step();
        assert!(init.finished() && !init.plat.sys.killed.contains(&starts(&init).last().unwrap().1));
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

    #[test]
    fn decodes_the_supervision_verbs() {
        assert_eq!(decode(b"pong"), Some(Request::Pong));
        assert_eq!(decode(b"stash hostname aurora box"), Some(Request::Stash("hostname", "aurora box")));
        assert_eq!(decode(b"stash hostname"), Some(Request::Stash("hostname", "")));
        assert_eq!(decode(b"restore 3"), Some(Request::Restore(3)));
        assert_eq!(decode(b"restore x"), None);
        assert!(!Request::Pong.is_admin() && Request::Pong.is_service());
    }

    const LIMITED: &str = "[service]\nname = \"lim\"\nexec = \"spin\"\n[limits]\ncpu_s = 30\nmemory_mb = 8\ncalls = [\"console\", \"memory\", \"ipc\"]\n[health]\ninterval_s = 2\ntimeout_ms = 500\n";

    #[test]
    fn limits_are_set_before_the_service_runs() {
        let mut init = Init::new(units(&[LIMITED]), Fake::default()).unwrap();
        init.boot();
        let p = pid(&init, "lim");
        assert_eq!(init.plat.sys.stopped_spawns, vec![p]);
        assert_eq!(init.plat.sys.limits, vec![(p, LIMIT_CPU, 30), (p, LIMIT_MEMORY, 8 * 256), (p, LIMIT_CALLS, 0b100011)]);
        assert_eq!(init.plat.sys.resumed, vec![p]);
        let d = init.plat.sys.details.last().unwrap().clone();
        assert!(d.contains("unit lim") && d.contains("limits    cpu 30 s, memory 8 MiB, calls console memory ipc") && d.contains("ping every 2 s"), "{}", d);
    }

    #[test]
    fn a_service_without_ipc_is_refused_at_load() {
        let src = "[service]\nname = \"mute\"\nexec = \"spin\"\n[limits]\ncalls = [\"console\"]\n";
        let e = Init::new(units(&[src]), Fake::default()).err().unwrap();
        assert!(e[0].contains("must keep \"ipc\""), "{:?}", e);
    }

    #[test]
    fn health_checks_ping_and_a_silent_service_is_restarted() {
        let mut init = Init::new(units(&[LIMITED]), Fake::default()).unwrap();
        init.boot();
        let p = pid(&init, "lim");
        init.plat.sys.now = 2000;
        init.step();
        assert!(init.plat.sys.sent.contains(&(p, String::from("ping"))));
        init.message(p, b"pong");
        init.plat.sys.now = 4000;
        init.step();
        init.plat.sys.now = 4500;
        init.step();
        assert_eq!(init.plat.sys.killed, vec![p]);
        assert!(init.plat.sys.log.iter().any(|l| l.contains("lim: running") && l.contains("backoff")), "{:?}", init.plat.sys.log);
        let t = init.table();
        assert!(t.contains("last: missed a health check"), "{}", t);
    }

    #[test]
    fn saved_state_is_given_back_after_a_restart() {
        let src = "[service]\nname = \"client\"\nexec = \"spin\"\n[restart]\nbase_ms = 100\n";
        let mut init = Init::new(units(&[src]), Fake::default()).unwrap();
        init.boot();
        let p = pid(&init, "client");
        init.message(p, b"stash hostname aurora");
        init.message(p, b"stash bad key with a value that is fine");
        init.message(999, b"stash x y"); // not a service: ignored
        init.plat.sys.exits.push_back((p, -11));
        init.plat.sys.now = 10_000;
        init.step();
        init.plat.sys.now = 10_100;
        init.step();
        let q = pid(&init, "client");
        assert_ne!(p, q);
        init.message(q, b"restore 0");
        init.message(q, b"restore 1");
        init.message(q, b"restore 2");
        let to_q: Vec<&str> = init.plat.sys.sent.iter().filter(|(t, _)| *t == q).map(|(_, m)| m.as_str()).collect();
        assert_eq!(to_q, ["stash 0 hostname aurora", "stash 1 bad key with a value that is fine", "stash-end 2"]);
        assert!(init.plat.sys.log.iter().any(|l| l.contains("ignored Stash")));
        let d = init.details();
        assert!(d.contains("saved     2 state entries") && d.contains("crashed or was killed (code -11)"), "{}", d);
    }

    #[test]
    fn args_are_passed_to_the_program() {
        let src = "[service]\nname = \"a\"\nexec = \"svctest\"\nargs = [\"silent\", \"x y\"]\n";
        let mut init = Init::new(units(&[src]), Fake::default()).unwrap();
        init.boot();
        let p = pid(&init, "a");
        assert_eq!(init.plat.sys.args, vec![(p, vec![String::from("silent"), String::from("x y")])]);
        assert!(init.plat.sys.stopped_spawns.is_empty());
        let bad = "[service]\nname = \"b\"\nexec = \"svctest\"\nargs = [\"\"]\n";
        assert!(Init::new(units(&[bad]), Fake::default()).is_err());
    }

    #[test]
    fn agentd_runs_user_units_and_initd_system_units() {
        let src = "[service]\nname = \"mine\"\nexec = \"svctest\"\n";
        let mut us = Vec::new();
        assert_eq!(admit_scoped(&mut us, src, Scope::User), Ok(String::from("mine")));
        assert_eq!(us[0].scope, Scope::User);
        assert!(Init::new_scoped(us.clone(), Fake::default(), Scope::User).is_ok());
        let e = Init::new(us, Fake::default()).err().unwrap();
        assert!(e[0].contains("LaunchAgents"), "{:?}", e);
    }
}
