//! The power daemon: the sleep and wake policy, outside the kernel.
//!
//! The kernel starts `powerd` under the power account with a system-call filter that leaves it the console,
//! memory and messages. Its policy engine is the `powerd` crate (`PowerCore`): assertions that hold sleep off,
//! clients registered for sleep and wake notices, and the deadline they get to acknowledge one. Around it this
//! program decides when to ask for sleep (a request, the daily schedule, idle time) and keeps the status text
//! that `pmset -g` and `power status` show. The protocol with the kernel is in `abi/poweripc.rs`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
#[path = "../../../abi/poweripc.rs"]
#[allow(dead_code)]
mod ipc;
use aurora_userland::sysabi::{self as s, Errno};
use aurora_userland::*;
use core::ptr::{addr_of, addr_of_mut, read_volatile as rv, write_volatile as wv};
use core::sync::atomic::{fence, Ordering};
use ipc::{Ctl, Event, Out};
use powercore::{Action, AckToken, AssertKind, Config, PowerCore, PowerError, PowerEvent, PowerSource, Phase, SleepReason, State, WakeKind};
entry!(main);

#[global_allocator]
static ALLOC: GrowHeap = GrowHeap::new(256 << 10, 4 << 20);

static mut CTL: *mut Ctl = core::ptr::null_mut();
fn ctl() -> *mut Ctl { unsafe { CTL } }
macro_rules! get { ($f:ident) => { { #[allow(unused_unsafe)] let v = unsafe { rv(addr_of!((*ctl()).$f)) }; v } }; }
macro_rules! put { ($f:ident, $v:expr) => { unsafe { wv(addr_of_mut!((*ctl()).$f), $v) } }; }

fn bail(why: &str) -> ! {
    Line::new().s("powerd: ").s(why).say();
    exit(1)
}

fn map(bytes: usize) -> *mut u8 {
    match mmap_anon(bytes, true, true) { Ok(p) => p, Err(_) => bail("out of memory") }
}

fn reason(r: u64) -> SleepReason {
    match r {
        ipc::REASON_IDLE => SleepReason::Idle,
        ipc::REASON_LID => SleepReason::LidClosed,
        ipc::REASON_BUTTON => SleepReason::PowerButton,
        ipc::REASON_BATTERY => SleepReason::LowBattery,
        ipc::REASON_DARK_WAKE => SleepReason::DarkWakeExpired,
        _ => SleepReason::Requested,
    }
}
fn reason_code(r: SleepReason) -> u64 {
    match r {
        SleepReason::Idle => ipc::REASON_IDLE,
        SleepReason::LidClosed => ipc::REASON_LID,
        SleepReason::PowerButton => ipc::REASON_BUTTON,
        SleepReason::LowBattery => ipc::REASON_BATTERY,
        SleepReason::DarkWakeExpired => ipc::REASON_DARK_WAKE,
        SleepReason::Requested => ipc::REASON_REQUESTED,
    }
}
fn kind_name(k: AssertKind) -> &'static str {
    match k {
        AssertKind::PreventUserIdleSystemSleep => "PreventUserIdleSystemSleep",
        AssertKind::PreventSystemSleep => "PreventSystemSleep",
        AssertKind::PreventDisplaySleep => "PreventDisplaySleep",
    }
}

fn platform_bit(k: AssertKind) -> u8 {
    match k {
        AssertKind::PreventUserIdleSystemSleep => 1,
        AssertKind::PreventSystemSleep => 2,
        AssertKind::PreventDisplaySleep => 4,
    }
}
fn errno(e: PowerError) -> u64 {
    (match e {
        PowerError::NoSuchAssertion | PowerError::NoSuchNode => Errno::NoEnt,
        PowerError::NotOwner => Errno::Perm,
        PowerError::TooManyAssertions => Errno::Again,
        PowerError::EmptyName | PowerError::BadState => Errno::Inval,
    }) as u64
}
fn hhmm(m: u64) -> String { format!("{:02}:{:02}", m / 60, m % 60) }

struct Daemon {
    core: PowerCore,
    out: *mut u8,
    status: *mut u8,
    hooks: BTreeSet<u32>,
    /// Effective assertion kinds requested by live client assertions.
    /// AuroraOS has no external platform assertion provider yet.
    platform_mask: u8,
    /// Settings (see `ipc::SETTINGS`).
    idle_min: u64,
    idle_wake: u64,
    /// When input last arrived, and whether a sleep this daemon asked for is on its way.
    last_activity: u64,
    asked: bool,
    schedule: Option<(u64, u64)>,
    minute: u64,
    fired: u64,
    /// Sleep notice in progress: (token, when, hooks told); last outcome for the status text.
    notice: Option<(u64, u64, usize)>,
    last: String,
    sleeps: u64,
    timeouts: u64,
    dirty: bool,
}

impl Daemon {
    fn emit(&mut self, kind: u32, client: u32, token: u64, a: u64, b: u64, text: &str) {
        // A full ring (64 answers the kernel has not read) means the kernel is not looking; wait for room.
        let t0 = uptime_ms();
        while get!(out_wr).wrapping_sub(get!(out_rd)) >= ipc::SLOTS as u32 {
            if uptime_ms().saturating_sub(t0) > 5_000 { bail("the kernel stopped reading answers"); }
            ring_kernel();
            sleep(1);
        }
        let mut o = Out { kind, client, token, a, b, text: [0; ipc::NAME] };
        ipc::set_name(&mut o.text, text);
        let wr = get!(out_wr);
        unsafe { wv(self.out.add((wr as usize % ipc::SLOTS) * ipc::OUT_BYTES) as *mut Out, o) };
        fence(Ordering::SeqCst);
        put!(out_wr, wr.wrapping_add(1));
        ring_kernel();
    }

    fn reply(&mut self, client: u32, ticket: u64, r: Result<u64, u64>) {
        if ticket == 0 { return; }
        match r {
            Ok(v) => self.emit(ipc::OUT_REPLY, client, ticket, 0, v, ""),
            Err(code) => self.emit(ipc::OUT_REPLY, client, ticket, code, 0, ""),
        }
    }

    fn ask_sleep(&mut self, r: u64, secs: u64, why: &str) {
        self.asked = true;
        self.emit(ipc::OUT_SLEEP, 0, 0, r, secs, why);
    }

    fn setting(&mut self, key: &str, v: u64) {
        let Some((k, lo, hi, _)) = ipc::SETTINGS.iter().find(|x| x.0 == key) else { return };
        if v < *lo || v > *hi { return; }
        match *k {
            "sleep" => self.idle_min = v,
            "idlewake" => self.idle_wake = v,
            "hookdeadline" => self.core.config_mut().hook_deadline_ms = v * 1000,
            "assertionmax" => self.core.config_mut().assertion_max_age_ms = (v != 0).then_some(v * 1000),
            _ => {}
        }
        self.dirty = true;
    }

    fn event(&mut self, e: Event, now: u64) {
        self.dirty = true;
        match e.kind {
            ipc::EV_WILL_SLEEP => {
                let why = ipc::name_text(&e.name);
                let hooks = self.core.hooks();
                Line::new().s("powerd: sleep notice (").s(if why.is_empty() { ipc::reason_text(e.a) } else { why }).s("), telling ").u(hooks as u64).s(" client(s)").say();
                self.notice = Some((e.token, now, hooks));
                self.core.on_event(now, PowerEvent::WillSleep { token: AckToken(e.token), reason: reason(e.a) });
            }
            ipc::EV_CAN_SLEEP => self.core.on_event(now, PowerEvent::CanSleep { token: AckToken(e.token) }),
            ipc::EV_WILL_POWER_ON => self.core.on_event(now, PowerEvent::WillPowerOn),
            ipc::EV_HAS_POWERED_ON => {
                let wake = if e.a == ipc::WAKE_DARK { WakeKind::Dark } else { WakeKind::Full };
                self.core.on_event(now, PowerEvent::HasPoweredOn { wake });
                self.asked = false;
                self.last_activity = now;
                Line::new().s("powerd: awake; told ").u(self.core.hooks() as u64).s(" client(s)").say();
            }
            ipc::EV_ACTIVITY => {
                self.last_activity = now;
                self.asked = false;
                self.core.on_event(now, PowerEvent::UserActivity);
            }
            ipc::EV_SOURCE => self.core.on_event(now, PowerEvent::PowerSourceChanged(if e.a == 1 { PowerSource::Battery } else { PowerSource::Ac })),
            ipc::EV_CLOCK => {
                self.minute = e.a;
                if let Some((sl, wk)) = self.schedule {
                    if e.a == sl && self.fired != e.b {
                        self.fired = e.b;
                        if self.core.blocks_idle_sleep() {
                            say("powerd: scheduled sleep held off by an assertion\n");
                        } else {
                            let secs = ((wk + 1440 - sl) % 1440) * 60;
                            self.ask_sleep(ipc::REASON_REQUESTED, secs, &format!("schedule (wake {})", hhmm(wk)));
                        }
                    }
                }
            }
            ipc::EV_SCHEDULE => self.schedule = (e.a < 1440 && e.b < 1440).then_some((e.a, e.b)),
            ipc::EV_SETTING => { let k = String::from(ipc::name_text(&e.name)); self.setting(&k, e.a); }
            ipc::EV_DIED => {
                self.hooks.remove(&e.client);
                self.core.client_died(now, e.client);
            }
            ipc::EV_REQUEST => self.request(e, now),
            _ => {}
        }
    }

    fn request(&mut self, e: Event, now: u64) {
        let (c, ticket) = (e.client, e.token);
        match e.a & 0xFF {
            ipc::REQ_ASSERT => {
                let kind = match e.a >> 8 { ipc::KIND_SYSTEM => AssertKind::PreventSystemSleep, ipc::KIND_DISPLAY => AssertKind::PreventDisplaySleep, _ => AssertKind::PreventUserIdleSystemSleep };
                let name = String::from(ipc::name_text(&e.name));
                let timeout = (e.b != 0).then_some(e.b.min(86_400_000));
                let r = self.core.create_assertion(now, c, kind, &name, timeout).map_err(errno);
                if let Ok(id) = r { Line::new().s("powerd: pid ").u(c as u64).s(" holds ").s(kind_name(kind)).s(" '").s(&name).s("' (id ").u(id).s(")").say(); }
                self.reply(c, ticket, r);
            }
            ipc::REQ_RELEASE => { let r = self.core.release_assertion(c, e.b).map(|_| 0).map_err(errno); self.reply(c, ticket, r); }
            ipc::REQ_HOOK => {
                if e.b != 0 { self.core.register_hook(c); self.hooks.insert(c); } else { self.core.unregister_hook(now, c); self.hooks.remove(&c); }
                self.reply(c, ticket, Ok(0));
            }
            ipc::REQ_ACK => self.core.client_ack(now, c, e.b),
            ipc::REQ_SLEEP => {
                let why = String::from(match ipc::name_text(&e.name) { "" => "requested", w => w });
                if !matches!(self.core.state(), State::Awake { .. } | State::DarkWake { .. }) {
                    self.reply(c, ticket, Err(Errno::Again as u64));
                } else {
                    self.ask_sleep(ipc::REASON_REQUESTED, e.b, &why);
                    self.reply(c, ticket, Ok(0));
                }
            }
            _ => self.reply(c, ticket, Err(Errno::Inval as u64)),
        }
    }

    fn actions(&mut self, now: u64) {
        for a in self.core.take_actions() {
            self.dirty = true;
            match a {
                Action::Allow(t) => {
                    if let Some((tok, at, n)) = self.notice.take().filter(|x| x.0 == t.0) {
                        self.sleeps += 1;
                        self.last = format!("{} client(s) told, sleep allowed after {} ms", n, now.saturating_sub(at));
                        let _ = tok;
                    }
                    self.emit(ipc::OUT_ALLOW, 0, t.0, 0, 0, "");
                }
                Action::Deny(t) => self.emit(ipc::OUT_DENY, 0, t.0, 0, 0, ""),
                Action::RequestSleep(r) => self.ask_sleep(reason_code(r), self.idle_wake, ipc::reason_text(reason_code(r))),
                Action::Notify { client, phase, seq } => {
                    let p = match phase {
                        Phase::WillSleep => ipc::PHASE_WILL_SLEEP,
                        Phase::WillPowerOn => ipc::PHASE_WILL_POWER_ON,
                        Phase::HasPoweredOn(WakeKind::Full) => ipc::PHASE_POWERED_ON,
                        Phase::HasPoweredOn(WakeKind::Dark) => ipc::PHASE_POWERED_ON_DARK,
                    };
                    self.emit(ipc::OUT_NOTIFY, client, 0, p as u64, seq, "");
                }
                Action::SetPlatformAssertion { kind, on } => {
                    let bit = platform_bit(kind);
                    if on { self.platform_mask |= bit; } else { self.platform_mask &= !bit; }
                    self.dirty = true;
                }
                Action::AssertionForceReleased { id, owner, kind } => {
                    Line::new().s("powerd: released ").s(kind_name(kind)).s(" id ").u(id).s(" of pid ").u(owner as u64).s(": held longer than assertionmax").say();
                }
                Action::HookTimedOut { client } => {
                    self.timeouts += 1;
                    Line::new().s("powerd: pid ").u(client as u64).s(" did not acknowledge the sleep notice in time; sleeping without it").say();
                }
                Action::PolicyUpdated(p) => {
                    Line::new().s("powerd: policy ").s(match p.mode { powerd::policy::PowerMode::Performance => "performance", powerd::policy::PowerMode::Balanced => "balanced", powerd::policy::PowerMode::PowerSaver => "power-saver" }).s(", thermal ").s(match p.thermal { powerd::policy::ThermalState::Normal => "normal", powerd::policy::ThermalState::Warm => "warm", powerd::policy::ThermalState::Hot => "hot", powerd::policy::ThermalState::Critical => "critical" }).s(", CPU cap ").u(p.cpu_performance_cap as u64).s("%, runtime device PM ").s(if p.runtime_device_pm { "on" } else { "off" }).say();
                }
                Action::Anomaly(w) => { Line::new().s("powerd: ").s(w).say(); }
            }
        }
    }

    /// Idle sleep: no input for the set time, nothing holding it off.
    fn idle(&mut self, now: u64) {
        if self.idle_min == 0 || self.asked || !matches!(self.core.state(), State::Awake { .. }) { return; }
        if now.saturating_sub(self.last_activity) < self.idle_min * 60_000 || self.core.blocks_idle_sleep() { return; }
        self.ask_sleep(ipc::REASON_IDLE, self.idle_wake, "idle");
    }

    fn publish(&mut self, now: u64) {
        if !self.dirty { return; }
        self.dirty = false;
        let mut t = String::new();
        let state = match self.core.state() {
            State::Awake { since } => format!("awake for {} s", now.saturating_sub(*since) / 1000),
            State::DarkWake { since, .. } => format!("maintenance wake for {} s", now.saturating_sub(*since) / 1000),
            State::Sleeping { waiting, deadline, .. } => format!("going to sleep: waiting for {} client(s), {} ms left", waiting.len(), deadline.saturating_sub(now)),
            State::Asleep { .. } => String::from("asleep"),
            State::Waking { .. } => String::from("waking"),
        };
        t.push_str(&format!("state      {}\n", state));
        let cfg = self.core.config();
        t.push_str(&format!("settings   sleep {} min{}, idlewake {} s, hookdeadline {} s, assertionmax {} s\n",
            self.idle_min, if self.idle_min == 0 { " (never)" } else { "" }, self.idle_wake, cfg.hook_deadline_ms / 1000, cfg.assertion_max_age_ms.unwrap_or(0) / 1000));
        match self.schedule {
            Some((sl, wk)) => t.push_str(&format!("schedule   sleep {}, wake {}\n", hhmm(sl), hhmm(wk))),
            None => t.push_str("schedule   none\n"),
        }
        if self.idle_min > 0 {
            t.push_str(&format!("idle       {} s since the last input\n", now.saturating_sub(self.last_activity) / 1000));
        }
        let hooks: Vec<String> = self.hooks.iter().map(|p| format!("{}", p)).collect();
        t.push_str(&format!("hooks      {} client(s){}{}\n", hooks.len(), if hooks.is_empty() { "" } else { ": pid " }, hooks.join(", ")));
        let audit = self.core.audit(now, 0);
        t.push_str(&format!("assertions {} held; idle sleep {}\n", audit.len(), if self.core.blocks_idle_sleep() { "held off" } else { "allowed" }));
        t.push_str(&format!("platform   assertion requests: idle={}, system={}, display={} (no external provider)\n",
            self.platform_mask & 1 != 0, self.platform_mask & 2 != 0, self.platform_mask & 4 != 0));
        let policy = self.core.policy_decision();
        let source = match self.core.source() { PowerSource::Ac => "AC", PowerSource::Battery => "battery" };
        let mode = match policy.mode {
            powercore::policy::PowerMode::Performance => "performance",
            powercore::policy::PowerMode::Balanced => "balanced",
            powercore::policy::PowerMode::PowerSaver => "power-saver",
        };
        let thermal = match policy.thermal {
            powercore::policy::ThermalState::Normal => "normal",
            powercore::policy::ThermalState::Warm => "warm",
            powercore::policy::ThermalState::Hot => "hot",
            powercore::policy::ThermalState::Critical => "critical",
        };
        let fan = match policy.fan {
            powercore::policy::FanPolicy::Firmware => "firmware",
            powercore::policy::FanPolicy::Quiet => "quiet",
            powercore::policy::FanPolicy::Aggressive => "aggressive",
            powercore::policy::FanPolicy::Emergency => "emergency",
        };
        t.push_str(&format!("policy     requested: {} on {}, thermal {}, CPU cap {}%, runtime PM {}, display idle {} ms, fan {}\\n",
            mode, source, thermal, policy.cpu_performance_cap,
            if policy.runtime_device_pm { "on" } else { "off" }, policy.display_idle_ms, fan));
        t.push_str(&format!("policy     provider: not connected; applied state unknown; low-battery sleep {}, thermal shutdown required {}\\n",
            policy.request_low_battery_sleep, policy.thermal_shutdown_required));
        for a in audit.iter().take(24) {
            t.push_str(&format!("  pid {}  {}  '{}'  {} s (id {})\n", a.owner, kind_name(a.kind), a.name, a.age_ms / 1000, a.id));
        }
        t.push_str(&format!("history    {} sleep(s) through powerd, {} late acknowledgement(s){}\n", self.sleeps, self.timeouts,
            if self.last.is_empty() { String::new() } else { format!("; last: {}", self.last) }));
        let b = t.as_bytes();
        let n = b.len().min(ipc::STATUS_MAX);
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), self.status, n) };
        put!(status_len, n as u32);
        fence(Ordering::SeqCst);
        put!(status_seq, get!(status_seq).wrapping_add(1));
        ring_kernel();
    }
}

fn main() -> i32 {
    // Nothing but the console, memory and messages from here on; anything else ends the process.
    let _ = restrict(s::ALLOW_CONSOLE | s::ALLOW_MEMORY | s::ALLOW_IPC, true);
    let mut b = [0u8; s::MSG_MAX + 4];
    loop {
        if let Ok((0, n)) = msg_recv_wait(&mut b, 1000) { if n > 0 && b[4] == ipc::MSG_START { break; } }
    }
    let ctl_bytes = (core::mem::size_of::<Ctl>() + 4095) & !4095;
    unsafe { CTL = map(ctl_bytes) as *mut Ctl };
    let ev = map(ipc::SLOTS * ipc::EVENT_BYTES);
    let out = map(ipc::SLOTS * ipc::OUT_BYTES);
    let status = map(ipc::STATUS_MAX);
    put!(ev_addr, ev as u64);
    put!(out_addr, out as u64);
    put!(status_addr, status as u64);
    put!(version, ipc::VERSION);
    put!(state, ipc::STATE_STARTING);
    fence(Ordering::SeqCst);
    put!(magic, ipc::MAGIC);
    Line::new().s("powerd: ctl ").h(ctl() as u64).say();

    let now = uptime_ms();
    let core = PowerCore::new(Config::default(), now, PowerSource::Ac);
    let mut d = Daemon { core, out, status, hooks: BTreeSet::new(), platform_mask: 0, idle_min: 0, idle_wake: 0, last_activity: now, asked: false,
        schedule: None, minute: u64::MAX, fired: u64::MAX, notice: None, last: String::new(), sleeps: 0, timeouts: 0, dirty: true };
    put!(state, ipc::STATE_READY);
    let mut status_at = 0;
    loop {
        let now = uptime_ms();
        // Events the kernel added: each slot checked by kind; an unknown kind is skipped.
        loop {
            let rd = get!(ev_rd);
            if rd == get!(ev_wr) { break; }
            fence(Ordering::SeqCst);
            let e: Event = unsafe { rv(ev.add((rd as usize % ipc::SLOTS) * ipc::EVENT_BYTES) as *const Event) };
            fence(Ordering::SeqCst);
            put!(ev_rd, rd.wrapping_add(1));
            d.event(e, now);
            d.actions(now);
        }
        d.core.tick(now);
        d.actions(now);
        d.idle(now);
        // The status shows ages and countdowns: refresh it every few seconds as well.
        if now >= status_at { status_at = now + 5_000; d.dirty = true; }
        d.publish(now);
        let next = d.core.next_deadline().map_or(1000, |t| t.saturating_sub(now).clamp(1, 1000));
        let _ = msg_recv_wait(&mut b, next);
    }
}
