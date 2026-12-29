//! The power port: the kernel's side of the power daemon (`powerd`, see `abi/poweripc.rs`).
//!
//! `powerd` decides when the machine sleeps and tells the processes that registered for it; the kernel keeps
//! the mechanism (`power::sleep_now`). Every sleep goes through here:
//!   1. a request (`power sleep`, the lock screen's Sleep button, `pmset sleepnow`, an admin process) is passed
//!      to `powerd` as a request from the system; `powerd` also asks on its own (the daily schedule, idle);
//!   2. `powerd` answers with `OUT_SLEEP`: the kernel hands it an ack token with `EV_WILL_SLEEP`;
//!   3. `powerd` tells its clients, waits for their acknowledgements (or its own deadline) and allows the
//!      token; the kernel sleeps then, or when its own deadline (`SLEEP_DEADLINE_MS`) passes without an answer;
//!   4. after the wake the kernel sends `EV_WILL_POWER_ON` and `EV_HAS_POWERED_ON`.
//! Without `powerd` (not installed, or ended more often than it is restarted) the kernel sleeps directly and
//! checks the daily schedule itself, as before.
//!
//! The `power` system call runs with the scheduler locked, so it only queues requests and reads answers in
//! [`SHARED`]; the main loop moves them to and from `powerd`. That lock never surrounds a call into `proc`.
use crate::power::Plan;
use crate::{proc, serial, Sess};
use crate::proc::sysabi::{self, Errno};
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurafs::Cred;
use core::mem::offset_of;
use core::sync::atomic::Ordering;

#[path = "../../abi/poweripc.rs"]
#[allow(dead_code)]
pub mod ipc;
use ipc::{Ctl, Event, Order, Out, Turn};

pub const POWER_UID: u32 = 905;
const MAP_LIMIT_PAGES: u64 = 2048;
const START_WAIT_MS: u64 = 3_000;
const RESTARTS: u32 = 3;
pub const SETTINGS_FILE: &str = aush::PMSET_FILE;
/// Requests waiting for room in `powerd`'s ring, from every process together.
const QUEUE_MAX: usize = 256;
/// Answers nobody collected are dropped after this long.
const RESULT_KEEP_MS: u64 = 60_000;
const CLIENTS_MAX: usize = 256;
/// All outstanding tickets plus retained replies, across clients.
const TICKETS_MAX: usize = 512;
/// An answer missing this long indicates a wedged policy process. Restart
/// instead of timing out a ticket while allowing its side effects to happen later.
const ANSWER_WAIT_MS: u64 = 60_000;
/// How long `powerd` has to start a sleep the kernel asked for.
const REQUEST_WAIT_MS: u64 = 2_000;

fn now_ms() -> u64 { crate::arch::idt::TICKS.load(Ordering::Relaxed) * 10 }

struct Shared {
    running: bool,
    queue: VecDeque<Event>,
    draining: usize,
    /// Tickets on their way: (ticket, pid, accepted at).
    pending: Vec<(u64, u32, u64)>,
    /// Answers: (ticket, pid, value for the caller's rax, when).
    results: Vec<(u64, u32, u64, u64)>,
    /// Processes that used the port (told to `powerd` when they end).
    clients: Vec<u32>,
    status: String,
    next_ticket: u64,
}

static SHARED: crate::klock::Mutex<Shared> = crate::klock::Mutex::new(Shared {
    running: false, queue: VecDeque::new(), draining: 0, pending: Vec::new(), results: Vec::new(), clients: Vec::new(),
    status: String::new(), next_ticket: 1,
});

/// Takes the shared lock with interrupts off, so a system call on this CPU cannot wait on the main loop.
fn shared<R>(f: impl FnOnce(&mut Shared) -> R) -> R {
    x86_64::instructions::interrupts::without_interrupts(|| f(&mut SHARED.lock()))
}

/// The `power` system call (scheduler locked: queue and answers only).
pub fn call(pid: u32, admin: bool, op: u64, a: u64, b: u64, name: [u8; ipc::NAME]) -> u64 {
    let mut sh = SHARED.lock();
    if op == sysabi::POWER_RESULT {
        if let Some(i) = sh.results.iter().position(|r| r.0 == a && r.1 == pid) { return sh.results.swap_remove(i).2; }
        return if sh.pending.iter().any(|p| p.0 == a && p.1 == pid) { Errno::Again.ret() } else { Errno::Inval.ret() };
    }
    if !sh.running { return Errno::Srch.ret(); }
    let (req, arg, val) = match op {
        sysabi::POWER_ASSERT if a <= sysabi::POWER_KIND_DISPLAY => (ipc::REQ_ASSERT, a, b),
        sysabi::POWER_RELEASE => (ipc::REQ_RELEASE, 0, a),
        sysabi::POWER_HOOK => (ipc::REQ_HOOK, 0, (a != 0) as u64),
        sysabi::POWER_ACK => (ipc::REQ_ACK, 0, a),
        sysabi::POWER_SET | sysabi::POWER_SLEEP if !admin => return Errno::Perm.ret(),
        sysabi::POWER_SET => (ipc::REQ_SET, 0, a),
        sysabi::POWER_SLEEP => (ipc::REQ_SLEEP, 0, a.min(86_400 * 7)),
        _ => return Errno::Inval.ret(),
    };
    if sh.queue.len().saturating_add(sh.draining) >= QUEUE_MAX { return Errno::Again.ret(); }
    if req != ipc::REQ_ACK &&
        (!ipc::ticket_room(sh.pending.len(), sh.results.len(), TICKETS_MAX) ||
         !ipc::ticket_room(sh.pending.iter().filter(|p| p.1 == pid).count(),
             sh.results.iter().filter(|r| r.1 == pid).count(), sysabi::POWER_PENDING_MAX)) {
        return Errno::Again.ret();
    }
    if !sh.clients.contains(&pid) {
        if sh.clients.len() >= CLIENTS_MAX { return Errno::Again.ret(); }
        sh.clients.push(pid);
    }
    let ticket = sh.next_ticket;
    let Some(next) = ticket.checked_add(1) else { return Errno::Again.ret() };
    sh.next_ticket = next;
    sh.queue.push_back(Event { kind: ipc::EV_REQUEST, client: pid, token: ticket, a: req | arg << 8, b: val, name });
    if req == ipc::REQ_ACK { return 0; }
    sh.pending.push((ticket, pid, now_ms()));
    ticket
}

/// `powerd`'s status text, for the `power` call's `POWER_STATUS` (scheduler locked).
pub fn status_bytes(out: &mut [u8]) -> usize {
    let sh = SHARED.lock();
    let n = sh.status.len().min(out.len());
    out[..n].copy_from_slice(&sh.status.as_bytes()[..n]);
    n
}

struct Sleep { token: u64, plan: Plan, deadline: u64, since: u64 }

pub struct Port {
    pid: u32,
    ctl: u64,
    ev_wr: u32,
    out_rd: u32,
    status_seq: u32,
    restarts: u32,
    ended_at: u64,
    token: u64,
    sleep: Option<Sleep>,
    /// A sleep the kernel asked `powerd` for, and by when `powerd` must have started it.
    requested: Option<(Plan, u64)>,
    /// The last input time passed on, when, and the local minute and schedule last sent.
    input_seen: u64,
    input_sent_at: u64,
    minute: u64,
    clock_at: u64,
    schedule: Option<(u64, u64)>,
    schedule_at: u64,
    clients_at: u64,
    pub sleeps: u64,
    pub late: u64,
    last: String,
    /// The protocol the running powerd speaks (1 through 3).
    version: u32,
    layout: [u64; 3],
    /// A failed copy or saturated kernel event backlog is a broken transport.
    failed: bool,
    /// Events waiting for room in powerd's ring, in order.
    backlog: VecDeque<Event>,
    /// Rate limits: policy requests and notices in the current window.
    rate: ipc::Rate,
    pub policy_requests: u64,
    pub policy_refused: u64,
}

/// Notices powerd asked to show, for the main loop: (warning, text).
static NOTES: crate::klock::Mutex<Vec<(bool, String)>> = crate::klock::Mutex::new(Vec::new());

/// Taken by the kernel task only and never under SCHED (the gate's side is `SHARED`), so it may be held across
/// calls into `proc` (docs/KERNEL-INVARIANTS.md §1).
static PORT: crate::klock::Mutex<Port> = crate::klock::outer(Port {
    pid: 0, ctl: 0, ev_wr: 0, out_rd: 0, status_seq: 0, restarts: 0, ended_at: 0, token: 0, sleep: None, requested: None,
    input_seen: 0, input_sent_at: 0, minute: u64::MAX, clock_at: 0, schedule: None, schedule_at: 0, clients_at: 0, sleeps: 0, late: 0,
    last: String::new(), version: 0, layout: [0; 3], failed: false, backlog: VecDeque::new(), rate: ipc::Rate::new(), policy_requests: 0, policy_refused: 0,
});

// SAFETY: `repr(C)`, only integers, floats and byte arrays.
unsafe impl proc::Plain for Ctl {}
// SAFETY: as `Ctl`.
unsafe impl proc::Plain for Out {}
fn read_ctl(pid: u32, at: u64) -> Option<Ctl> {
    let c: Ctl = proc::peek_plain(pid, at)?;
    if c.magic != ipc::MAGIC || !(ipc::MIN_VERSION..=ipc::VERSION).contains(&c.version) ||
        c.status_len as usize > ipc::STATUS_MAX { return None; }
    for (lo, hi) in ipc::layout_ranges(at, &c)? {
        proc::user_span(lo, 0, hi - lo)?;
    }
    Some(c)
}

/// Saved settings: `key=value` lines of keys `powerd` knows, values within their limits.
pub fn read_settings(s: &mut Sess) -> Vec<(String, u64)> {
    let Ok(b) = s.fs.read_file(&Cred::KERNEL, SETTINGS_FILE) else { return Vec::new() };
    String::from_utf8_lossy(&b).lines().filter_map(|l| {
        let (k, v) = l.split_once('=')?;
        let v: u64 = v.trim().parse().ok()?;
        let (_, lo, hi, _) = ipc::SETTINGS.iter().find(|x| x.0 == k.trim())?;
        (v >= *lo && v <= *hi).then(|| (String::from(k.trim()), v))
    }).collect()
}

fn write_setting(s: &mut Sess, key: &str, value: u64) -> Result<(), String> {
    let mut all = read_settings(s);
    all.retain(|(k, _)| k != key);
    all.push((String::from(key), value));
    let body: String = all.iter().map(|(k, v)| format!("{}={}\n", k, v)).collect();
    let r = if s.fs.stat(&Cred::KERNEL, SETTINGS_FILE).is_ok() { s.fs.write_file(&Cred::KERNEL, SETTINGS_FILE, body.as_bytes(), false) }
        else { s.fs.provision_file(SETTINGS_FILE, 0, aurafs::Sphere::System, aurafs::NodeKind::File, body.as_bytes()).map(|_| ()) };
    r.map_err(|e| String::from(e.as_str()))?;
    s.fs.sync().map_err(|e| String::from(e.as_str()))
}

/// Checks a setting against the table: the key's canonical name, or why not.
pub fn check_setting(key: &str, value: u64) -> Result<&'static str, String> {
    let Some((k, lo, hi, _)) = ipc::SETTINGS.iter().find(|x| x.0 == key) else {
        return Err(format!("unknown setting '{}' (known: {})", key, ipc::SETTINGS.iter().map(|x| x.0).collect::<Vec<_>>().join(", ")));
    };
    if value < *lo || value > *hi { return Err(format!("{} must be {} to {}", k, lo, hi)); }
    Ok(k)
}

impl Port {
    /// The control block's addresses and the kernel-owned cursors are fixed
    /// by the handshake and our own writes; only daemon cursors may advance.
    fn checked_ctl(&self) -> Option<Ctl> {
        let c = read_ctl(self.pid, self.ctl)?;
        (c.version == self.version && [c.ev_addr, c.out_addr, c.status_addr] == self.layout &&
            c.ev_wr == self.ev_wr && c.out_rd == self.out_rd &&
            self.ev_wr.wrapping_sub(c.ev_rd) <= ipc::SLOTS as u32 &&
            c.out_wr.wrapping_sub(self.out_rd) <= ipc::SLOTS as u32).then_some(c)
    }
    fn put(&self, off: usize, bytes: &[u8]) -> bool { proc::poke_at(self.pid, self.ctl, off as u64, bytes) }
    fn wake(&self) { proc::kernel_send(self.pid, &[ipc::MSG_WAKE]); }

    /// Adds an event to `powerd`'s ring; false when the ring is full.
    fn send(&mut self, e: Event) -> bool {
        if self.pid == 0 || self.failed { return false; }
        let Some(c) = self.checked_ctl() else { self.failed = true; return false };
        if self.ev_wr.wrapping_sub(c.ev_rd) >= ipc::SLOTS as u32 { return false; }
        // SAFETY: `Event` is `repr(C)` integers without padding, and `transmute` checks the size.
        let raw: [u8; ipc::EVENT_BYTES] = unsafe { core::mem::transmute(e) };
        if !proc::poke_at(self.pid, c.ev_addr, ((self.ev_wr as usize % ipc::SLOTS) * ipc::EVENT_BYTES) as u64, &raw) { self.failed = true; return false; }
        core::sync::atomic::fence(Ordering::SeqCst);
        self.ev_wr = self.ev_wr.wrapping_add(1);
        let ok = self.put(offset_of!(Ctl, ev_wr), &self.ev_wr.to_le_bytes());
        if !ok { self.failed = true; }
        ok
    }

    /// Sends a kernel event, or queues it behind what is waiting when powerd's ring is full: a clock or
    /// schedule event that was dropped would never come again (powerd would miss a scheduled sleep).
    fn event(&mut self, kind: u32, token: u64, a: u64, b: u64, name: &str) -> bool {
        let mut n = [0u8; ipc::NAME];
        ipc::set_name(&mut n, name);
        self.post(Event { kind, client: 0, token, a, b, name: n })
    }

    /// Sends now if there is room and nothing is waiting, else queues behind what is waiting (order kept).
    fn post(&mut self, e: Event) -> bool {
        if self.pid == 0 || self.failed { return false; }
        if self.backlog.is_empty() && self.send(e) { return true; }
        if self.failed || self.backlog.len() >= 512 {
            // Dropping a lifecycle event can leave assertions or provider state
            // permanently out of sync. Reconstruct state in a fresh daemon instead.
            self.failed = true;
            return false;
        }
        self.backlog.push_back(e);
        true
    }

    fn flush(&mut self) -> bool {
        let mut sent = false;
        while let Some(e) = self.backlog.front().copied() {
            if !self.send(e) { break; }
            self.backlog.pop_front();
            sent = true;
        }
        sent
    }

    /// Protocol 2: the providers, the device topology and the last telemetry set, to a powerd that just started.
    fn announce(&mut self, devices: &[(u32, u32, u64, String)]) {
        if self.version < 2 { return; }
        crate::pwrprov::reset_generations();
        for (id, name, caps, step) in crate::pwrprov::PROVIDERS {
            let mut n = [0u8; ipc::NAME];
            ipc::set_name(&mut n, name);
            self.post(Event { kind: ipc::EV_PROVIDER, client: id, token: 0, a: caps, b: ipc::PROVIDER_VERSION | step << 16, name: n });
        }
        for (id, parent, flags, name) in devices.iter().take(ipc::DEVICES_MAX) {
            let mut n = [0u8; ipc::NAME];
            ipc::set_name(&mut n, name);
            self.post(Event { kind: ipc::EV_DEVICE, client: *id, token: 0, a: *parent as u64, b: *flags, name: n });
        }
        if let Some((seq, recs, at)) = crate::acpisvc::latest_telemetry() { self.post_telemetry(seq, &recs, at); }
    }

    fn post_telemetry(&mut self, seq: u64, recs: &[crate::acpisvc::Rec], at: u64) {
        if self.version < 2 || self.pid == 0 { return; }
        for r in recs {
            self.post(Event { kind: ipc::EV_TELEMETRY, client: 0, token: seq, a: r.0 | (r.1 as u64) << 8 | r.2 << 16, b: at, name: r.3 });
        }
    }

    /// Takes over a `powerd` that `launch` started: sends it the saved settings and the power source.
    fn adopt(&mut self, settings: Vec<(String, u64)>, pid: u32, ctl: u64, devices: &[(u32, u32, u64, String)]) {
        self.pid = pid; self.ctl = ctl; self.ev_wr = 0; self.out_rd = 0; self.status_seq = 0;
        self.failed = false;
        let Some(c) = read_ctl(pid, ctl).filter(|c| c.ev_rd == 0 && c.ev_wr == 0 && c.out_rd == 0 &&
            c.out_wr <= ipc::SLOTS as u32) else { self.lost("published an invalid control block at attach"); return };
        self.version = c.version;
        self.layout = [c.ev_addr, c.out_addr, c.status_addr];
        self.backlog.clear();
        // Sent again to the new process: an impossible schedule differs from any real one (or none).
        self.minute = u64::MAX; self.schedule_at = 0; self.clock_at = 0; self.schedule = Some((u64::MAX, u64::MAX));
        for (k, v) in settings { self.event(ipc::EV_SETTING, 0, v, 0, &k); }
        self.event(ipc::EV_SOURCE, 0, 0, 0, "");
        self.announce(devices);
        self.wake();
        shared(|sh| sh.running = true);
        serial::write_line(&format!("[ ok ] power: sleep and wake policy in powerd (pid {}, uid {}, console/memory/messages only); the kernel keeps ACPI S3 and the devices", pid, POWER_UID));
        if self.version < 3 { crate::runtime_pm::authority_lost(); }
        if self.version >= 2 {
            serial::write_line(&format!("[ ok ] power: powerd speaks power protocol {}: it owns the power policy{}; {} kernel provider(s), {} device(s) announced",
                self.version, if self.version >= 3 { " and every device's runtime power state" } else { " (device runtime power management stays with the kernel's rules)" },
                crate::pwrprov::PROVIDERS.len(), devices.len().min(ipc::DEVICES_MAX)));
        } else {
            serial::write_line("[warn] power: powerd speaks power protocol 1 only: the kernel's fallback policy stays in force");
        }
    }

    /// `powerd` ended or broke the protocol: forget it. A sleep waiting on it goes ahead; requests on their way
    /// fail with `Srch`.
    fn lost(&mut self, why: &str) {
        if self.pid == 0 { return; }
        for l in proc::take_lines(self.pid) { serial::write_line(&l); }
        if proc::alive(self.pid) { let _ = proc::end(self.pid, 0, true); }
        serial::write_line(&format!("[warn] power: powerd {}", why));
        self.pid = 0;
        self.ended_at = now_ms();
        let t = now_ms();
        shared(|sh| {
            sh.running = false;
            sh.queue.clear();
            sh.draining = 0;
            for (ticket, pid, _) in core::mem::take(&mut sh.pending) { sh.results.push((ticket, pid, Errno::Srch.ret(), t)); }
            sh.clients.clear();
            sh.status.clear();
        });
        if let Some(sl) = self.sleep.as_mut() { sl.deadline = 0; }
        if self.sleep.is_none() { if let Some((plan, _)) = self.requested.take() { self.sleep = Some(Sleep { token: 0, plan, deadline: 0, since: now_ms() }); } }
        self.backlog.clear();
        self.version = 0;
        self.layout = [0; 3];
        self.failed = false;
        crate::runtime_pm::authority_lost();
        // No policy authority now: the kernel's fallback takes over from the last telemetry.
        crate::pwrprov::fallback_after_loss();
    }

    /// A policy request from powerd: checked, carried out by the kernel provider, answered.
    fn policy(&mut self, (provider, request, generation, mechanisms): (u32, u64, u64, u64), want: Option<ipc::Observed>, t: u64) {
        self.policy_requests += 1;
        let none = |result| crate::pwrprov::Ack { result, applied: 0, unsupported: 0, failed: 0, observed: ipc::Observed::default() };
        let mut quiet = false;
        let ack = if !crate::pwrprov::PROVIDERS.iter().any(|p| p.0 == provider) {
            self.policy_refused += 1;
            return;
        } else if let Turn::Busy { first } = self.rate.work(t) {
            quiet = !first;
            none(ipc::PROV_BUSY)
        } else if let Some(want) = want {
            crate::pwrprov::apply(provider, generation, mechanisms, &want)
        } else {
            none(ipc::PROV_INVALID)
        };
        if ack.result == ipc::PROV_BUSY || ack.result == ipc::PROV_INVALID { self.policy_refused += 1; }
        if ack.result == ipc::PROV_OK || ack.result == ipc::PROV_PARTIAL {
            if let Some(cap) = ack.observed.cpu_cap.filter(|_| ack.applied & ipc::MECH_CPU_CAP != 0) {
                let steps = crate::proc::throttle();
                serial::write_line(&format!("[ ok ] power: provider kernel-cpu applied generation {}: applications may use {}% of the CPU ({} of {} ticks withheld)",
                    generation, cap, steps, crate::proc::THROTTLE_STEPS));
            }
            if let Some(ms) = ack.observed.display_idle_ms.filter(|_| ack.applied & ipc::MECH_DISPLAY != 0) {
                serial::write_line(&format!("[ ok ] power: provider kernel-display applied generation {}: blank after {}{}", generation, if ms == 0 { String::from("never") } else { format!("{} s", ms / 1000) },
                    if ack.observed.display_sparing == Some(true) { "; the desktop draws sparingly" } else { "" }));
            }
        } else if !quiet {
            serial::write_line(&format!("[warn] power: provider {} answered generation {}: result {}", provider, generation, ack.result));
        }
        self.post(Event { kind: ipc::EV_PROVIDER_ACK, client: provider, token: request, a: generation,
            b: ack.result | ack.applied << 8 | ack.unsupported << 16 | ack.failed << 24, name: ack.observed.encode() });
    }

    /// Starts sleeping: hands `powerd` an ack token. False when there is no `powerd` (sleep directly).
    fn begin(&mut self, plan: Plan, reason: u64) -> bool {
        if self.pid == 0 { return false; }
        if self.sleep.is_some() { return true; }
        self.token += 1;
        let token = self.token;
        if !self.event(ipc::EV_WILL_SLEEP, token, reason, plan.secs, &plan.why) { return false; }
        self.wake();
        let t = now_ms();
        self.sleep = Some(Sleep { token, plan, deadline: t + ipc::SLEEP_DEADLINE_MS, since: t });
        crate::power::enter(crate::power::Phase::Preparing);
        true
    }
}

/// Creates `powerd` held, under its own account and sandbox, with its limits. Nothing of it runs yet.
fn prepare() -> Result<u32, String> {
    let image = crate::program("powerd").ok_or_else(|| String::from("powerd is not installed"))?;
    let pid = proc::spawn_held("powerd", &image, POWER_UID, "power")?;
    proc::sandbox(pid, sysabi::ALLOW_CONSOLE | sysabi::ALLOW_MEMORY | sysabi::ALLOW_IPC, None);
    proc::set_map_limit(pid, MAP_LIMIT_PAGES);
    proc::mark_port(pid);
    Ok(pid)
}

/// A `powerd` initd started that the main loop has not taken over yet (0: none).
static PENDING: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// initd starts `powerd` (its `powerd` unit): the kernel creates it held, under its own account and sandbox,
/// and the main loop hands it its control block on the next pass. A `powerd` that is already running (initd
/// started again after a failure) is the one the new initd gets: there is only ever one. Runs in the kernel
/// task's spawn job; the caller (initd only, checked by `proc`) becomes its parent and hears when it ends.
pub fn spawn_for_init() -> Result<u32, String> {
    let running = PORT.lock().pid;
    if running != 0 && proc::alive(running) {
        serial::write_line(&format!("[ ok ] power: initd took over the running powerd (pid {})", running));
        return Ok(running);
    }
    let pending = PENDING.load(Ordering::Relaxed);
    if pending != 0 && proc::alive(pending) { return Ok(pending); }
    let pid = prepare()?;
    PENDING.store(pid, Ordering::Relaxed);
    Ok(pid)
}

/// Starts `powerd` and waits for it to name its control block. Called without the `PORT` lock: the wait dozes,
/// which lends CPU 0 to programs, so no spin lock may be held (docs/KERNEL-INVARIANTS.md §1).
fn launch() -> Result<(u32, u64), String> {
    let pid = prepare()?;
    proc::release(pid);
    handshake(pid)
}

/// Hands a released `powerd` its start message and waits for its control block.
fn handshake(pid: u32) -> Result<(u32, u64), String> {
    if !proc::kernel_send(pid, &[ipc::MSG_START]) { let _ = proc::end(pid, 0, true); return Err(String::from("it did not take the start message")); }
    let t0 = now_ms();
    let mut ctl = 0;
    while ctl == 0 && proc::alive(pid) && now_ms().saturating_sub(t0) < START_WAIT_MS {
        proc::serve_memory_only(pid);
        for l in proc::take_lines(pid) {
            match l.strip_prefix("powerd: ctl 0x") { Some(h) => ctl = u64::from_str_radix(h.trim(), 16).unwrap_or(0), None => serial::write_line(&l) }
        }
        if ctl == 0 { proc::doze(); }
    }
    if ctl == 0 || read_ctl(pid, ctl).is_none() { if proc::alive(pid) { let _ = proc::end(pid, 0, true); } return Err(String::from("it did not answer")); }
    Ok((pid, ctl))
}

/// Starts `powerd` at boot; without it the kernel runs the sleep policy itself. Where initd runs, initd starts
/// it (its `powerd` unit) and the kernel only waits for it.
pub fn start(s: &mut Sess) {
    if proc::init_managed() {
        serial::write_line("[ ok ] power: powerd is started and supervised by initd; the kernel runs the sleep policy until it is up");
        return;
    }
    match launch() {
        Ok((pid, ctl)) => { let settings = read_settings(s); let devs = crate::pwrprov::topology(&s.host.hw.pci); PORT.lock().adopt(settings, pid, ctl, &devs); }
        Err(e) => serial::write_line(&format!("[warn] power: powerd did not start ({}); the kernel runs the sleep policy itself", e)),
    }
}

pub fn running() -> bool { PORT.lock().pid != 0 }
pub fn pid() -> u32 { PORT.lock().pid }

/// A sleep the kernel was asked for (`power sleep`, the lock screen): passed to `powerd` as a request from the
/// system. Returns the plan back when there is no `powerd`, to sleep directly.
pub fn request(plan: Plan) -> Option<Plan> {
    let mut p = PORT.lock();
    if p.pid == 0 { return Some(plan); }
    let mut n = [0u8; ipc::NAME];
    ipc::set_name(&mut n, &plan.why);
    if !p.post(Event { kind: ipc::EV_REQUEST, client: 0, token: 0, a: ipc::REQ_SLEEP, b: plan.secs, name: n }) {
        // The ring is full: do not lose the request; sleep through the port directly.
        let ok = p.begin(Plan { secs: plan.secs, why: plan.why.clone() }, ipc::REASON_REQUESTED);
        return if ok { None } else { Some(plan) };
    }
    p.wake();
    // powerd decides how the sleep goes, not whether: if it does not start one soon, the kernel does.
    p.requested = Some((plan, now_ms() + REQUEST_WAIT_MS));
    None
}

/// Checks a setting (the admin's `pmset <key> <value>`) and passes it to `powerd`; the shell stores it.
pub fn push_setting(key: &str, value: u64) -> Result<String, String> {
    let k = check_setting(key, value)?;
    let mut p = PORT.lock();
    if p.pid != 0 { p.event(ipc::EV_SETTING, 0, value, 0, k); p.wake(); }
    Ok(String::from(k))
}

/// One pass of the main loop: requests to `powerd`, its answers, its log lines, the clock, input and ended
/// clients. Returns a plan when the machine should sleep now.
pub fn poll(s: &mut Sess, last_input_ms: u64) -> Option<Plan> {
    let mut p = PORT.lock();
    let t = now_ms();
    if p.pid != 0 && !proc::alive(p.pid) { p.lost("ended"); }
    if p.pid == 0 && proc::init_managed() {
        // initd started one: take it over (its start message, control block, settings and devices).
        let pending = PENDING.swap(0, Ordering::Relaxed);
        if pending != 0 && proc::alive(pending) {
            drop(p);
            let r = handshake(pending);
            let settings = if r.is_ok() { read_settings(s) } else { Vec::new() };
            let devs = if r.is_ok() { crate::pwrprov::topology(&s.host.hw.pci) } else { Vec::new() };
            p = PORT.lock();
            match r {
                Ok((pid, ctl)) => { p.adopt(settings, pid, ctl, &devs); serial::write_line(&format!("[ ok ] power: powerd (pid {}, uid {}, console/memory/messages only) started by initd", pid, POWER_UID)); }
                // Ended by the handshake: initd sees it end and applies its restart policy.
                Err(e) => serial::write_line(&format!("[warn] power: powerd from initd did not start: {}", e)),
            }
        }
        if p.pid == 0 { return p.sleep.take().map(|sl| sl.plan); }
    }
    if p.pid == 0 {
        if p.restarts < RESTARTS && p.ended_at != 0 && t.saturating_sub(p.ended_at) >= 1000 && crate::has_program("powerd") {
            p.restarts += 1;
            let n = p.restarts;
            // The start waits for powerd with CPU 0 lent: not under the lock.
            drop(p);
            let r = launch();
            let settings = if r.is_ok() { read_settings(s) } else { Vec::new() };
            let devs = if r.is_ok() { crate::pwrprov::topology(&s.host.hw.pci) } else { Vec::new() };
            p = PORT.lock();
            match r {
                Ok((pid, ctl)) => { p.adopt(settings, pid, ctl, &devs); serial::write_line(&format!("[ ok ] power: powerd started again (pid {}, restart {} of {})", pid, n, RESTARTS)); }
                Err(e) => { serial::write_line(&format!("[warn] power: powerd did not start again: {}", e)); p.ended_at = t; }
            }
        }
        // A sleep that was waiting on powerd goes ahead.
        return p.sleep.take().map(|sl| sl.plan);
    }
    if p.failed || p.checked_ctl().is_none() { p.lost("broke its transport"); return None; }
    let expired = shared(|sh| sh.pending.iter().any(|x| t.saturating_sub(x.2) >= ANSWER_WAIT_MS));
    if expired { p.lost("left a client request unanswered"); return None; }
    for l in proc::take_lines(p.pid) { serial::write_line(&l); }
    let mut woke = p.flush();
    // Clients that ended, looked for before the requests are taken: whatever one asked for is among them.
    let gone: Vec<u32> = if t >= p.clients_at {
        p.clients_at = t + 1000;
        let clients = shared(|sh| sh.clients.clone());
        clients.into_iter().filter(|&c| !proc::alive(c)).collect()
    } else { Vec::new() };
    // Client requests. Settings are the kernel's (it stores them); the rest go to powerd.
    let mut reqs = shared(|sh| {
        let reqs = core::mem::take(&mut sh.queue);
        sh.draining = reqs.len();
        reqs
    });
    while let Some(e) = reqs.pop_front() {
        if e.kind == ipc::EV_REQUEST && e.a & 0xFF == ipc::REQ_SET {
            let key = String::from(ipc::name_text(&e.name));
            let r = match check_setting(&key, e.b) {
                Ok(k) => match write_setting(s, k, e.b) { Ok(()) => { p.event(ipc::EV_SETTING, 0, e.b, 0, k); woke = true; 0 } Err(_) => Errno::NoSpc.ret() },
                Err(_) => Errno::Inval.ret(),
            };
            shared(|sh| { sh.pending.retain(|x| x.0 != e.token); sh.results.push((e.token, e.client, r, t)); });
            continue;
        }
        if !p.backlog.is_empty() || !p.send(e) { reqs.push_front(e); break; }
        woke = true;
    }
    let unsent = !reqs.is_empty();
    shared(|sh| {
        while let Some(e) = reqs.pop_back() { sh.queue.push_front(e); }
        sh.draining = 0;
    });
    // Input (at most once a second), the local minute, the schedule (every ten seconds).
    if last_input_ms != p.input_seen && t.saturating_sub(p.input_sent_at) >= 1000 {
        p.input_seen = last_input_ms;
        p.input_sent_at = t;
        woke |= p.event(ipc::EV_ACTIVITY, 0, 0, 0, "");
    }
    if t >= p.clock_at {
        p.clock_at = t + 1000;
        let now = crate::rtc::local();
        let minute = (now.hour as u64) * 60 + now.minute as u64;
        if minute != p.minute { p.minute = minute; woke |= p.event(ipc::EV_CLOCK, 0, minute, now.epoch() / 60, ""); }
    }
    if t >= p.schedule_at {
        p.schedule_at = t + 10_000;
        let sched = aush::read_schedule(&mut s.fs).map(|(a, b)| (a as u64, b as u64));
        if sched != p.schedule {
            p.schedule = sched;
            let (a, b) = sched.unwrap_or((ipc::NO_SCHEDULE, 0));
            woke |= p.event(ipc::EV_SCHEDULE, 0, a, b, "");
        }
    }
    // powerd hears that a client ended after everything it asked for, and hears it for certain: it drops what the
    // client held then, and a hold that came later would stay. With requests still waiting, the next look does it.
    if !gone.is_empty() && !unsent {
        for &c in &gone { p.post(Event { kind: ipc::EV_DIED, client: c, token: 0, a: 0, b: 0, name: [0; ipc::NAME] }); }
        woke = true;
    }
    if !unsent {
        shared(|sh| {
            sh.clients.retain(|c| !gone.contains(c));
            sh.pending.retain(|x| !gone.contains(&x.1));
            sh.results.retain(|r| !gone.contains(&r.1));
        });
    }
    shared(|sh| sh.results.retain(|r| t.saturating_sub(r.3) < RESULT_KEEP_MS));
    if woke { p.wake(); }
    if p.failed { p.lost("saturated its event backlog or failed a copy"); return None; }
    // powerd's answers.
    let Some(c) = p.checked_ctl() else { p.lost("broke its control block"); return None };
    let n = c.out_wr.wrapping_sub(p.out_rd);
    if n > ipc::SLOTS as u32 { p.lost("broke its answer ring"); return None; }
    for _ in 0..n {
        let mut raw = [0u8; ipc::OUT_BYTES];
        if !proc::peek_at(p.pid, c.out_addr, ((p.out_rd as usize % ipc::SLOTS) * ipc::OUT_BYTES) as u64, &mut raw) { p.lost("unmapped its answer ring"); return None; }
        p.out_rd = p.out_rd.wrapping_add(1);
        // Publish before handling the order: handling it may post another event
        // and revalidate the kernel-owned cursors.
        if !p.put(offset_of!(Ctl, out_rd), &p.out_rd.to_le_bytes()) {
            p.lost("unmapped its answer cursor"); return None;
        }
        let o: Out = proc::plain(&raw);
        let Some(order) = Order::read(&o, p.version) else { continue };
        match order {
            Order::Answer { token, refused } => {
                let Some(sl) = p.sleep.as_mut().filter(|sl| sl.token == token) else { continue };
                // A sleep notice cannot be refused: a deny counts as an answer.
                sl.deadline = 0;
                sl.token = u64::MAX;
                if refused { serial::write_line("[warn] power: powerd refused a sleep notice; sleeping anyway"); }
            }
            Order::Sleep { secs, reason, why } => {
                if p.begin(Plan { secs, why: String::from(why) }, reason) { p.requested = None; }
            }
            Order::Notify { client, phase, seq } => {
                // Only to a process that used the port; never to the kernel or powerd itself.
                let known = shared(|sh| sh.clients.contains(&client));
                if !known || client == p.pid { continue; }
                let mut m = [0u8; 10];
                m[0] = ipc::NOTE_TAG; m[1] = phase;
                m[2..].copy_from_slice(&seq.to_le_bytes());
                proc::kernel_send(client, &m);
            }
            Order::Policy { provider, request, generation, mechanisms, want } => { p.policy((provider, request, generation, mechanisms), want, t); woke = true; }
            Order::Device { device, request, action, arg } => {
                p.policy_requests += 1;
                let (res, flags, line) = match p.rate.work(t) {
                    Turn::Go => crate::runtime_pm::apply(device, action, arg),
                    Turn::Busy { first } => (ipc::PROV_BUSY, 0, if first { format!("[warn] power: powerd asked for more than {} changes in a second; the rest wait", ipc::WORK_PER_SEC) } else { String::new() }),
                };
                if res != ipc::PROV_OK && res != ipc::PROV_UNSUPPORTED { p.policy_refused += 1; }
                if !line.is_empty() { serial::write_line(&line); }
                p.post(Event { kind: ipc::EV_DEVICE_ACK, client: device, token: request, a: res, b: flags, name: [0; ipc::NAME] });
                woke = true;
            }
            Order::Shutdown { why, .. } => {
                if crate::pwrprov::shutdown_requested(format!("{} (powerd)", why)) {
                    serial::write_line(&format!("[fail] power: powerd asks for an emergency power-off: {}", why));
                }
            }
            Order::Note { code, arg, subject } => {
                let mut text = String::new();
                if !p.rate.note(t) { continue; }
                if !ipc::note_render(code, arg, subject, &mut text) { p.policy_refused += 1; continue; }
                let mut q = NOTES.lock();
                if q.len() < 8 { q.push((ipc::note_warns(code), text)); }
            }
            Order::Reply { client, ticket, value } => {
                let v = match value { Ok(v) => v, Err(code) => (-(code as i64)) as u64 };
                shared(|sh| {
                    if let Some(i) = sh.pending.iter().position(|x| x.0 == ticket && x.1 == client) {
                        sh.pending.swap_remove(i);
                        sh.results.push((ticket, client, v, t));
                    }
                });
            }
        }
        if p.failed { break; }
    }
    if p.failed { p.lost("saturated its event backlog or failed a copy"); return None; }
    if woke { p.wake(); }
    let Some(c) = p.checked_ctl() else { p.lost("broke its control block"); return None };
    if c.status_seq != p.status_seq {
        let len = c.status_len as usize;
        let mut b = alloc::vec![0u8; len];
        if len > 0 && !proc::peek(p.pid, c.status_addr, &mut b) { p.lost("unmapped its status text"); return None; }
        let Some(after) = p.checked_ctl() else { p.lost("broke its status control block"); return None };
        if after.status_seq == c.status_seq && after.status_len == c.status_len {
            p.status_seq = c.status_seq;
            let text: String = String::from_utf8_lossy(&b).chars().filter(|ch| *ch == '\n' || !ch.is_control()).collect();
            shared(|sh| sh.status = text);
        }
    }
    if p.sleep.is_some() { p.requested = None; }
    if p.requested.as_ref().is_some_and(|r| t >= r.1) {
        let (plan, _) = p.requested.take().unwrap();
        serial::write_line("[warn] power: powerd did not take up the sleep request; the kernel starts it");
        if !p.begin(Plan { secs: plan.secs, why: plan.why.clone() }, ipc::REASON_REQUESTED) { return Some(plan); }
    }
    // The sleep in progress: allowed, or out of time.
    let ready = p.sleep.as_ref().map(|sl| (sl.deadline == 0 || t >= sl.deadline, sl.token == u64::MAX, t.saturating_sub(sl.since)));
    match ready {
        Some((true, allowed, ms)) => {
            let sl = p.sleep.take().unwrap();
            p.sleeps += 1;
            if allowed {
                p.last = format!("allowed by powerd after {} ms", ms);
                serial::write_line(&format!("[ ok ] power: powerd allowed the sleep after {} ms", ms));
            } else {
                p.late += 1;
                p.last = format!("powerd did not answer within {} ms; slept anyway", ipc::SLEEP_DEADLINE_MS);
                serial::write_line(&format!("[warn] power: powerd did not answer the sleep notice within {} ms; sleeping anyway", ipc::SLEEP_DEADLINE_MS));
            }
            Some(sl.plan)
        }
        _ => None,
    }
}

/// After the wake (or a sleep that did not happen): tells `powerd`, with what woke the machine.
pub fn resumed(slept: bool) {
    let mut p = PORT.lock();
    if p.pid == 0 { return; }
    p.input_seen = u64::MAX;
    let src = if slept { crate::power::LAST_WAKE.load(Ordering::Relaxed) } else { ipc::WAKE_SRC_NOT_SLEPT };
    p.post(Event { kind: ipc::EV_WILL_POWER_ON, client: 0, token: 0, a: 0, b: 0, name: [0; ipc::NAME] });
    p.post(Event { kind: ipc::EV_HAS_POWERED_ON, client: 0, token: 0, a: ipc::WAKE_FULL, b: src, name: [0; ipc::NAME] });
    p.wake();
}

/// New telemetry (from acpisvc): the kernel's safety net and fallback see it; a protocol-2 powerd gets it.
/// Returns a sleep reason when the fallback policy (no protocol-2 powerd) wants sleep.
pub fn telemetry_pass() -> Option<String> {
    let (seq, recs, at) = crate::acpisvc::take_telemetry()?;
    let mut p = PORT.lock();
    let deciding = p.pid != 0 && !p.failed && p.version >= 2;
    let r = crate::pwrprov::telemetry(seq, &recs, at, !deciding);
    if deciding { p.post_telemetry(seq, &recs, at); p.wake(); }
    r
}

/// Notices powerd asked to show.
pub fn take_notes() -> Vec<(bool, String)> { core::mem::take(&mut *NOTES.lock()) }

/// True while a protocol-3 powerd decides devices' runtime power states.
pub fn deciding_devices() -> bool { let p = PORT.lock(); p.pid != 0 && !p.failed && p.version >= 3 }

/// A device's flags changed after the topology was sent (its driver went away): a protocol-3 powerd hears of it
/// and decides. False when no such powerd runs (the caller applies the fallback rules).
pub fn device_changed(d: &crate::drivers::pci::Dev) -> bool {
    let mut p = PORT.lock();
    if p.pid == 0 || p.version < 3 { return false; }
    let Some((id, parent, flags, name)) = crate::pwrprov::topology(core::slice::from_ref(d)).into_iter().next() else { return false };
    let mut n = [0u8; ipc::NAME];
    ipc::set_name(&mut n, &name);
    let posted = p.post(Event { kind: ipc::EV_DEVICE, client: id, token: 0, a: parent as u64, b: flags, name: n });
    p.wake();
    posted
}

/// True while a protocol-2 powerd owns the policy.
pub fn deciding() -> bool { let p = PORT.lock(); p.pid != 0 && !p.failed && p.version >= 2 }

/// Lines for `power status` and `pmset -g`.
pub fn report() -> Vec<String> {
    let p = PORT.lock();
    let mut v = Vec::new();
    if p.pid == 0 {
        v.push(String::from(if !crate::has_program("powerd") { "  policy   in the kernel (powerd is not installed)" } else { "  policy   in the kernel (powerd is not running)" }));
        return v;
    }
    v.push(format!("  policy   powerd (pid {}, uid {}, power protocol {}); {} sleep(s) through the port, {} past the kernel's {} s deadline{}",
        p.pid, POWER_UID, p.version, p.sleeps, p.late, ipc::SLEEP_DEADLINE_MS / 1000, if p.last.is_empty() { String::new() } else { format!("; last: {}", p.last) }));
    v.push(format!("  port     {} policy request(s) from powerd, {} refused; {} event(s) waiting for room", p.policy_requests, p.policy_refused, p.backlog.len()));
    let status = shared(|sh| sh.status.clone());
    for l in status.lines().take(80) { v.push(format!("  {}", l)); }
    v
}
