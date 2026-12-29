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
use powercore::emergency::{Emergency, Step};
use powercore::graph::{NodeId, PowerGraph};
use powercore::devpm::DevicePm;
use powercore::provider::{self as prov, AckOutcome, MechState, Orchestrator, Request};
use powercore::telemetry::{self as tele, Store};
entry!(main);

#[global_allocator]
static ALLOC: GrowHeap = GrowHeap::new(256 << 10, 6 << 20);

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
fn secs(ms: u64) -> String { if ms == 0 { String::from("never") } else { format!("{} s", ms / 1000) } }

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

pub struct Daemon {
    core: PowerCore,
    ev: *const u8,
    out: *mut u8,
    status: *mut u8,
    hooks: BTreeSet<u32>,
    /// Effective assertion kinds requested by live client assertions. PreventDisplaySleep reaches the display
    /// provider through the policy (display timeout 0); the others act through the sleep state machine.
    platform_mask: u8,
    /// Protocol 2: telemetry, providers, emergencies, the device tree, the last wake.
    tele: Store,
    orch: Orchestrator,
    emerg: Emergency,
    devices: Vec<(u32, u32, u64, String)>,
    graph: PowerGraph,
    root: Option<NodeId>,
    nodes: Vec<(u32, NodeId)>,
    /// Protocol 3: per-device runtime power management decisions, and the policy's switch for them.
    devpm: DevicePm,
    runtime_pm: bool,
    /// The alarm of the sleep in progress is a maintenance alarm (its wake is dark).
    maintenance_alarm: bool,
    /// A dark wake is in progress: the display is asked to stay blank.
    dark_display: bool,
    last_wake: u64,
    sleep_failed: bool,
    summary_at: u64,
    /// Settings (see `ipc::SETTINGS`).
    idle_min: u64,
    idle_wake: u64,
    /// When input last arrived, and whether a sleep this daemon asked for is on its way.
    last_activity: u64,
    asked: bool,
    schedule: Option<(u64, u64)>,
    minute: u64,
    /// The current minute since the epoch (from the kernel's clock event), so a schedule that arrives during
    /// its own sleep minute still fires once.
    stamp: u64,
    fired: u64,
    /// Sleep notice in progress: (token, when, hooks told); last outcome for the status text.
    notice: Option<(u64, u64, usize)>,
    last: String,
    sleeps: u64,
    timeouts: u64,
    dirty: bool,
    status_at: u64,
}

impl Daemon {
    fn emit(&mut self, kind: u32, client: u32, token: u64, a: u64, b: u64, text: &str) {
        let mut o = Out { kind, client, token, a, b, text: [0; ipc::NAME] };
        ipc::set_name(&mut o.text, text);
        self.emit_raw(o);
    }

    fn reply(&mut self, client: u32, ticket: u64, r: Result<u64, u64>) {
        if ticket == 0 { return; }
        match r {
            Ok(v) => self.emit(ipc::OUT_REPLY, client, ticket, 0, v, ""),
            Err(code) => self.emit(ipc::OUT_REPLY, client, ticket, code, 0, ""),
        }
    }

    /// Sleeps once when the current minute is the schedule's sleep minute.
    fn check_schedule(&mut self) {
        let Some((sl, wk)) = self.schedule else { return };
        if self.minute != sl || self.stamp == u64::MAX || self.fired == self.stamp { return; }
        self.fired = self.stamp;
        if self.core.blocks_idle_sleep() {
            say("powerd: scheduled sleep held off by an assertion\n");
        } else {
            let secs = ((wk + 1440 - sl) % 1440) * 60;
            self.ask_sleep(ipc::REASON_REQUESTED, secs, &format!("schedule (wake {})", hhmm(wk)));
        }
    }

    fn ask_sleep(&mut self, r: u64, secs: u64, why: &str) {
        self.asked = true;
        // An alarm for an idle or lid sleep is for maintenance: that wake is dark. A schedule or request is not.
        self.maintenance_alarm = secs > 0 && r != ipc::REASON_REQUESTED;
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
            _ => {
                let mut cfg = self.core.policy_config();
                match *k {
                    "displaysleep" => cfg.display_idle_ms = v * 1000,
                    "acmode" => if let Some(m) = powercore::policy::PowerMode::from_setting(v) { cfg.ac_mode = m },
                    "batterymode" => if let Some(m) = powercore::policy::PowerMode::from_setting(v) { cfg.battery_mode = m },
                    "lowbattery" => cfg.low_battery_percent = v as u8,
                    "criticalbattery" => cfg.critical_battery_percent = v as u8,
                    _ => return,
                }
                if let Err(e) = self.core.set_policy_config(cfg) {
                    Line::new().s("powerd: setting ").s(k).s(" refused: ").s(&format!("{:?}", e)).s(" (the policy in force is kept)").say();
                }
            }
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
                if !self.asked { self.maintenance_alarm = false; }
                self.core.on_event(now, PowerEvent::WillSleep { token: AckToken(e.token), reason: reason(e.a) });
            }
            ipc::EV_CAN_SLEEP => self.core.on_event(now, PowerEvent::CanSleep { token: AckToken(e.token) }),
            ipc::EV_WILL_POWER_ON => self.core.on_event(now, PowerEvent::WillPowerOn),
            ipc::EV_HAS_POWERED_ON => {
                let wake = powercore::platform::wake_kind(e.a, e.b, self.maintenance_alarm);
                self.maintenance_alarm = false;
                if wake == WakeKind::Dark { Line::new().s("powerd: maintenance wake (dark): back to sleep unless someone uses the machine").say(); }
                self.dark_display = wake == WakeKind::Dark;
                self.last_wake = e.b;
                if e.b == ipc::WAKE_SRC_NOT_SLEPT { self.sleep_failed = true; } else { self.emerg.woke(now); }
                Line::new().s("powerd: wake source: ").s(ipc::wake_source_text(e.b)).say();
                self.core.on_event(now, PowerEvent::HasPoweredOn { wake });
                if self.dark_display {
                    // Nobody is looking: the display blanks after a second without input.
                    let mut p = self.core.policy_decision();
                    p.display_idle_ms = 1000;
                    let reqs = self.orch.decide(now, p);
                    self.send_requests(reqs);
                }
                self.asked = false;
                self.last_activity = now;
                Line::new().s("powerd: awake; told ").u(self.core.hooks() as u64).s(" client(s)").say();
            }
            ipc::EV_ACTIVITY => {
                self.last_activity = now;
                self.asked = false;
                self.core.on_event(now, PowerEvent::UserActivity);
                if self.dark_display {
                    // Someone is here: a full wake, with the policy's own display timeout.
                    self.dark_display = false;
                    Line::new().s("powerd: input during the maintenance wake: fully awake").say();
                    let reqs = self.orch.decide(now, self.core.policy_decision());
                    self.send_requests(reqs);
                }
            }
            ipc::EV_SOURCE => self.core.on_event(now, PowerEvent::PowerSourceChanged(if e.a == 1 { PowerSource::Battery } else { PowerSource::Ac })),
            ipc::EV_CLOCK => {
                self.minute = e.a;
                self.stamp = e.b;
                self.check_schedule();
            }
            ipc::EV_SCHEDULE => {
                self.schedule = (e.a < 1440 && e.b < 1440).then_some((e.a, e.b));
                // The kernel looks for a new schedule every ten seconds: one set just before its sleep minute can
                // arrive after that minute's clock event, and is checked against the current minute here.
                self.check_schedule();
            }
            ipc::EV_SETTING => { let k = String::from(ipc::name_text(&e.name)); self.setting(&k, e.a); }
            ipc::EV_DIED => {
                self.hooks.remove(&e.client);
                self.core.client_died(now, e.client);
            }
            ipc::EV_REQUEST => self.request(e, now),
            ipc::EV_TELEMETRY => {
                let (kind, idx, flags) = (e.a & 0xFF, ((e.a >> 8) & 0xFF) as u8, e.a >> 16);
                match self.tele.record(e.token, kind, idx, flags, e.b, &e.name, now) {
                    Ok(true) => self.telemetry_set(now),
                    Ok(false) => {}
                    Err(r) => { Line::new().s("powerd: telemetry refused: ").s(&format!("{:?}", r)).say(); }
                }
            }
            ipc::EV_PROVIDER => {
                let name = String::from(ipc::name_text(&e.name));
                Line::new().s("powerd: provider ").u(e.client as u64).s(" '").s(&name).s("': ").s(&prov::mech_list(e.a)).say();
                let reqs = self.orch.register(now, e.client, &name, e.a, e.b & 0xFFFF, e.b >> 16);
                self.send_requests(reqs);
            }
            ipc::EV_PROVIDER_ACK => {
                let (res, applied, unsup, failed) = (e.b & 0xFF, (e.b >> 8) & 0xFF, (e.b >> 16) & 0xFF, (e.b >> 24) & 0xFF);
                let out = self.orch.ack(now, e.client, e.token, e.a, res, applied, unsup, failed, &e.name);
                if out == AckOutcome::Busy { Line::new().s("powerd: provider ").u(e.client as u64).s(" was busy: generation ").u(e.a).s(" goes out again").say(); }
                else if out != AckOutcome::Accepted { Line::new().s("powerd: acknowledgement refused (").s(&format!("{:?}", out)).s(") from provider ").u(e.client as u64).say(); }
                else { Line::new().s("powerd: provider ").u(e.client as u64).s(" generation ").u(e.a).s(": ").s(prov::result_text(res)).say(); }
            }
            ipc::EV_PROVIDER_LOST => self.orch.lost(now, e.client),
            ipc::EV_DEVICE => {
                let name = String::from(ipc::name_text(&e.name));
                let known = self.devices.iter().position(|d| d.0 == e.client);
                match known {
                    // Announced again: its flags changed (a driver went away or came).
                    Some(i) => self.devices[i].2 = e.b,
                    None if self.devices.len() < ipc::DEVICES_MAX => {
                        let parent = self.nodes.iter().find(|n| n.0 == e.a as u32).map(|n| n.1).or(self.root);
                        // D3hot-capable devices have states 0..=3; others only on (0).
                        if let Ok(id) = self.graph.add(&name, parent, if e.b & ipc::DS_PM != 0 { 3 } else { 0 }) { self.nodes.push((e.client, id)); }
                        self.devices.push((e.client, e.a as u32, e.b, name.clone()));
                    }
                    None => return,
                }
                let battery = self.core.source() == PowerSource::Battery;
                if let Some(x) = self.devpm.device(now, e.client, e.b, &name, self.runtime_pm, battery) { self.send_devices(alloc::vec![x]); }
            }
            ipc::EV_DEVICE_ACK => {
                if !self.devpm.ack(now, e.client, e.token, e.a, e.b) { Line::new().s("powerd: device answer refused (nothing pending) for ").h(e.client as u64).say(); }
                else {
                    let name = self.devpm.devices().iter().find(|d| d.id == e.client).map(|d| d.name.clone()).unwrap_or_default();
                    Line::new().s("powerd: device ").s(&name).s(": ").s(powercore::devpm::result_name(e.a)).s(if e.b & ipc::DS_SUSPENDED != 0 { ", in D3hot" } else { ", in D0" }).say();
                }
                self.dirty = true;
            }
            _ => {}
        }
    }

    /// A whole telemetry set arrived: the policy sees it; a closing lid or the sleep button asks for sleep.
    fn telemetry_set(&mut self, now: u64) {
        self.summary_at = now;
        let sum = self.tele.summary(now, &self.core.policy_config());
        self.core.update_telemetry(&sum);
        if self.tele.take_lid_closed() && matches!(self.core.state(), State::Awake { .. }) {
            Line::new().s("powerd: lid closed: asking for sleep").say();
            self.ask_sleep(ipc::REASON_LID, self.idle_wake, "lid closed");
        }
        // The kernel deals with the power button itself: it must work without powerd.
        if self.tele.take_buttons().contains(&ipc::BUTTON_SLEEP) && matches!(self.core.state(), State::Awake { .. }) {
            Line::new().s("powerd: sleep button: asking for sleep").say();
            self.ask_sleep(ipc::REASON_BUTTON, self.idle_wake, "sleep button");
        }
    }

    fn send_requests(&mut self, reqs: Vec<Request>) {
        for r in reqs {
            self.emit_raw(Out { kind: ipc::OUT_POLICY, client: r.provider, token: r.id, a: r.generation, b: r.mechanisms, text: r.values.encode() });
        }
    }

    /// Protocol 3: device decisions to the kernel.
    fn send_devices(&mut self, xs: Vec<powercore::devpm::Send>) {
        for (id, token, act) in xs {
            let (a, b) = act.wire();
            let name = self.devpm.devices().iter().find(|d| d.id == id).map(|d| d.name.clone()).unwrap_or_default();
            Line::new().s("powerd: device ").s(&name).s(": ").s(&act.text()).say();
            self.emit_raw(Out { kind: ipc::OUT_DEVICE, client: id, token, a, b, text: [0; ipc::NAME] });
        }
        self.dirty = true;
    }

    fn emit_raw(&mut self, o: Out) {
        // A full ring (64 answers the kernel has not read) means the kernel is not looking; wait for room.
        let t0 = uptime_ms();
        while get!(out_wr).wrapping_sub(get!(out_rd)) >= ipc::SLOTS as u32 {
            if uptime_ms().saturating_sub(t0) > 5_000 { bail("the kernel stopped reading answers"); }
            ring_kernel();
            sleep(1);
        }
        let wr = get!(out_wr);
        unsafe { wv(self.out.add((wr as usize % ipc::SLOTS) * ipc::OUT_BYTES) as *mut Out, o) };
        fence(Ordering::SeqCst);
        put!(out_wr, wr.wrapping_add(1));
        ring_kernel();
    }

    /// Provider deadlines, stale telemetry, and the emergency sequences.
    fn safety(&mut self, now: u64) {
        let again = self.orch.tick(now);
        if !again.is_empty() { self.dirty = true; self.send_requests(again); }
        // Readings age: the policy is re-resolved every few seconds even without new telemetry, so a stale
        // reading stops counting (and a held thermal state is shown as held).
        if now.saturating_sub(self.summary_at) >= 5_000 {
            self.summary_at = now;
            let sum = self.tele.summary(now, &self.core.policy_config());
            self.core.update_telemetry(&sum);
        }
        let d = self.core.policy_decision();
        let zone = match self.tele.summary(now, &self.core.policy_config()).zone { Some(z) => format!("thermal zone {}", z), None => String::from("the machine") };
        let failed = core::mem::take(&mut self.sleep_failed);
        for st in self.emerg.step(now, &d, &zone, "the battery", failed) {
            self.dirty = true;
            match st {
                Step::Note { code, arg, ref subject } => { Line::new().s("powerd: notice: ").s(&st.text()).say(); self.emit(ipc::OUT_NOTE, 0, 0, code, arg, subject); }
                Step::Sleep(why) => { Line::new().s("powerd: ").s(&why).s(": asking for sleep").say(); self.ask_sleep(ipc::REASON_BATTERY, 0, "low battery"); }
                Step::Shutdown { thermal, why } => {
                    Line::new().s("powerd: emergency power-off: ").s(&why).say();
                    self.emit(ipc::OUT_SHUTDOWN, 0, 0, if thermal { ipc::SHUTDOWN_THERMAL } else { ipc::SHUTDOWN_BATTERY }, 0, &why);
                }
                Step::Log(l) => { Line::new().s("powerd: ").s(&l).say(); }
            }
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
                    let src = match self.core.source() { PowerSource::Ac => "AC", PowerSource::Battery => "battery" };
                    Line::new().s("powerd: policy ").s(p.mode.name()).s(" on ").s(src).s(", thermal ").s(p.thermal.name()).s(", CPU cap ").u(p.cpu_performance_cap as u64)
                        .s("%, runtime device PM ").s(if p.runtime_device_pm { "on" } else { "off" }).s(", display idle ").s(&secs(p.display_idle_ms)).say();
                    let reqs = self.orch.decide(now, p);
                    self.send_requests(reqs);
                    self.runtime_pm = p.runtime_device_pm;
                    let battery = self.core.source() == PowerSource::Battery;
                    let xs = self.devpm.replan(now, self.runtime_pm, battery);
                    self.send_devices(xs);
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
        let held = self.core.assertions();
        t.push_str(&format!("assertions {} held; idle sleep {}\n", held.len(), if self.core.blocks_idle_sleep() { "held off" } else { "allowed" }));
        t.push_str(&format!("platform   assertion requests: idle={}, system={}, display={} (display: through the policy to the display provider)\n",
            self.platform_mask & 1 != 0, self.platform_mask & 2 != 0, self.platform_mask & 4 != 0));
        let policy = self.core.policy_decision();
        let source = match self.core.source() { PowerSource::Ac => "AC", PowerSource::Battery => "battery" };
        let input = self.core.policy_input();
        let thermal = match input.temperature_millicelsius {
            Some(tc) => format!("{} ({} C{}{}{})", policy.thermal.name(), tele::mc(tc),
                input.passive_millicelsius.map_or(String::new(), |p| format!(", passive {} C", tele::mc(p))),
                input.critical_trip_millicelsius.map_or(String::new(), |c| format!(", critical {} C", tele::mc(c))),
                if self.core.thermal_held() { "; HELD: readings stale" } else { "" }),
            None => format!("{} (no temperature reading)", policy.thermal.name()),
        };
        t.push_str(&format!("power      {} on {}; thermal {}; battery {}\n", policy.mode.name(), source, thermal,
            input.battery_percent.map_or(String::from("unknown"), |p| format!("{}%{}", p, if input.battery_charging { " charging" } else { "" }))));
        t.push_str(&format!("policy     requested (generation {}): CPU cap {}%, runtime PM {}, display idle {}{}, fan {}; low-battery sleep {}, thermal shutdown {}\n",
            self.orch.requested().map_or(0, |r| r.1), policy.cpu_performance_cap, if policy.runtime_device_pm { "on" } else { "off" }, secs(policy.display_idle_ms),
            if policy.display_held { " (held by PreventDisplaySleep)" } else { "" }, policy.fan.name(), policy.request_low_battery_sleep, policy.thermal_shutdown_required));
        for (m, name) in ipc::MECH_NAMES {
            let st = self.orch.mech_state(m);
            let detail = match (st, self.orch.observed_by(m)) {
                (MechState::Applied, Some((p, o))) => {
                    let v = match m {
                        ipc::MECH_CPU_CAP => o.cpu_cap.map_or(String::from("?"), |c| format!("{}%{}", c, if p.cap_step > 0 { format!(" ({}.{}% steps)", p.cap_step / 10, p.cap_step % 10) } else { String::new() })),
                        ipc::MECH_RUNTIME_PM => o.runtime_pm.map_or(String::from("?"), |b| String::from(if b { "on" } else { "off" })),
                        ipc::MECH_DISPLAY => o.display_idle_ms.map_or(String::from("?"), |d| format!("{}{}", secs(d as u64), if o.display_blanked == Some(true) { ", blanked now" } else { "" })
                            + if o.display_sparing == Some(true) { ", drawn sparingly" } else { "" }),
                        ipc::MECH_THERMAL_SHUTDOWN => String::from(if o.shutdown_armed == Some(true) { "armed" } else { "not armed" }),
                        _ => String::from("?"),
                    };
                    format!("applied by {}: {}", p.name, v)
                }
                (MechState::Unsupported, _) if m == ipc::MECH_FAN => String::from("unsupported: no fan control provider (firmware-managed)"),
                (s, _) => String::from(s.name()),
            };
            t.push_str(&format!("mechanism  {:<16} {}\n", name, detail));
        }
        if self.orch.providers().is_empty() {
            t.push_str("providers  none connected: applied state unknown\n");
        }
        for p in self.orch.providers() {
            t.push_str(&format!("provider   {} {} ({}): {} ack(s), {} failure(s){}{}\n", p.id, p.name, prov::mech_list(p.caps), p.acks, p.failures,
                p.last_ack_at.map_or(String::from(", no answer yet"), |a| format!(", last answer {} s ago", now.saturating_sub(a) / 1000)),
                p.last_error.as_ref().map_or(String::new(), |e| format!("; last problem: {}", e))));
        }
        t.push_str(&format!("providers  {} pending, {} answer(s) refused\n", self.orch.pending(), self.orch.refused));
        for l in self.tele.lines(now) { t.push_str(&l); t.push('\n'); }
        t.push_str(&self.emerg.status(now)); t.push('\n');
        if !self.devices.is_empty() {
            let count = |f: u64| self.devices.iter().filter(|d| d.2 & f != 0).count();
            let order: Vec<&str> = self.graph.sleep_order().into_iter().filter_map(|n| self.graph.node(n)).filter(|n| n.max_state > 0).take(6).map(|n| n.name.as_str()).collect();
            t.push_str(&format!("devices    {} in the power tree (the kernel's PCI topology), {} with PCI PM, {} can wake, {} suspended, {} with the driver power contract, {} bridge(s)\n",
                self.devices.len(), count(ipc::DS_PM), count(ipc::DS_WAKE), count(ipc::DS_SUSPENDED), count(ipc::DS_CONTRACT), count(ipc::DS_BRIDGE)));
            if !order.is_empty() { t.push_str(&format!("devices    suspend order (children first): {}\n", order.join(", "))); }
        }
        for l in self.devpm.lines() { t.push_str(&l); t.push('\n'); }
        if self.devpm.refused_acks > 0 { t.push_str(&format!("devpm      {} device answer(s) refused\n", self.devpm.refused_acks)); }
        t.push_str(&format!("wake       last wake source: {}\n", ipc::wake_source_text(self.last_wake)));
        for h in self.orch.history.iter().rev().take(8) { t.push_str(&format!("transition {}\n", h)); }
        for a in held.iter().take(24) {
            t.push_str(&format!("  pid {}  {}  '{}'  {} s (id {})\n", a.owner, kind_name(a.kind), a.name, now.saturating_sub(a.created_ms) / 1000, a.id));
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

/// Maps the control block and the rings, names them to the kernel, and gives a daemon that knows nothing yet.
pub fn start() -> Daemon {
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
    // The tree has one root: what hangs off no bridge hangs off the root complex.
    let mut graph = PowerGraph::new();
    let root = graph.add("root complex", None, 0).ok();
    let d = Daemon { core, ev, out, status, hooks: BTreeSet::new(), platform_mask: 0,
        tele: Store::new(), orch: Orchestrator::new(now.max(1)), emerg: Emergency::new(), devices: Vec::new(), graph, root, nodes: Vec::new(), devpm: DevicePm::new(now), runtime_pm: true, maintenance_alarm: false, dark_display: false,
        last_wake: 0, sleep_failed: false, summary_at: now,
        idle_min: 0, idle_wake: 0, last_activity: now, asked: false,
        schedule: None, minute: u64::MAX, stamp: u64::MAX, fired: u64::MAX, notice: None, last: String::new(), sleeps: 0, timeouts: 0, dirty: true, status_at: 0 };
    put!(state, ipc::STATE_READY);
    d
}

/// Everything there is to do now: the events the kernel added, then what time brings. Returns how many
/// milliseconds may pass before the next turn, if no message comes first.
pub fn turn(d: &mut Daemon) -> u64 {
    let now = uptime_ms();
    // Each slot is checked by kind; an unknown kind is skipped.
    loop {
        let rd = get!(ev_rd);
        if rd == get!(ev_wr) { break; }
        fence(Ordering::SeqCst);
        let e: Event = unsafe { rv(d.ev.add((rd as usize % ipc::SLOTS) * ipc::EVENT_BYTES) as *const Event) };
        fence(Ordering::SeqCst);
        put!(ev_rd, rd.wrapping_add(1));
        d.event(e, now);
        d.actions(now);
    }
    d.core.tick(now);
    d.actions(now);
    d.safety(now);
    d.actions(now);
    d.idle(now);
    let resend = d.devpm.due(now);
    if !resend.is_empty() { d.send_devices(resend); }
    // The status shows ages and countdowns: refresh it every few seconds as well.
    if now >= d.status_at { d.status_at = now + 5_000; d.dirty = true; }
    d.publish(now);
    d.core.next_deadline().into_iter().chain(d.orch.next_deadline()).chain(d.devpm.next_deadline()).min().map_or(1000, |t| t.saturating_sub(now).clamp(1, 1000))
}

fn main() -> i32 {
    // Nothing but the console, memory and messages from here on; anything else ends the process.
    let _ = restrict(s::ALLOW_CONSOLE | s::ALLOW_MEMORY | s::ALLOW_IPC, true);
    let mut b = [0u8; s::MSG_MAX + 4];
    loop {
        if let Ok((0, n)) = msg_recv_wait(&mut b, 1000) { if n > 0 && b[4] == ipc::MSG_START { break; } }
    }
    let mut d = start();
    loop {
        let next = turn(&mut d);
        let _ = msg_recv_wait(&mut b, next);
    }
}
