//! A kernel for powerd to talk to: it keeps the rings, stamps requests with their client, puts the machine to sleep,
//! carries out policy and device decisions up to the real rate limit, and holds powerd to what the port promises.
//! powerd is the program itself (`userland/src/bin/powerd.rs`), and its records are read by the code the kernel
//! reads them with (`Order` and `Rate` in `abi/poweripc.rs`).
use crate::powerd::{self, Daemon};
use aurora_userland as host;
use powercore::wire::{self, Ctl, Event, Order, Out, Rate, Telemetry, Turn};
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};

/// The fuzzer's bytes, one after the other; zeros when they are used up.
struct Bytes<'a> { b: &'a [u8], at: usize }
impl Bytes<'_> {
    fn left(&self) -> bool { self.at < self.b.len() }
    fn u8(&mut self) -> u8 { self.at += 1; self.b.get(self.at - 1).copied().unwrap_or(0) }
    fn u64(&mut self) -> u64 { u64::from_le_bytes(core::array::from_fn(|_| self.u8())) }
    fn below(&mut self, n: usize) -> usize { if n < 256 { self.u8() as usize % n } else { (self.u8() as usize | (self.u8() as usize) << 8) % n } }
    fn name(&mut self) -> [u8; wire::NAME] { core::array::from_fn(|_| self.u8()) }
}

/// A client's hold on sleep, as the kernel knows it from the answers.
struct Hold { pid: u32, kind: u64, since: u64, until: u64 }
#[derive(Default)]
struct Provider { asked: u64, done: u64 }
#[derive(Default)]
struct Device { flags: u64, idle: Option<u64> }
struct Sleep { token: u64, since: u64, patience: u64, told: BTreeMap<u32, (u64, bool)> }
enum Wish { Hold(u64, u64), Release(u64), Other }

pub struct Kernel {
    ctl: *mut Ctl,
    ev_wr: u32,
    out_rd: u32,
    backlog: VecDeque<Event>,
    /// Events of any content were sent: only the form of the answers is checked.
    wild: bool,
    rate: Rate,
    tickets: u64,
    wishes: BTreeMap<u64, (u32, Wish)>,
    /// Every client there was, and whether it ended.
    clients: BTreeMap<u32, bool>,
    holds: BTreeMap<u64, Hold>,
    providers: BTreeMap<u32, Provider>,
    devices: BTreeMap<u32, Device>,
    generation: u64,
    runtime_pm: bool,
    sleep: Option<Sleep>,
    token: u64,
    patience: u64,
    /// Whether an age limit on holds was ever set: powerd may have released any.
    limited: bool,
    seq: u64,
    minute: u64,
    seen: Seen,
}
/// What came of a run.
#[derive(Clone, Copy, Default, Debug)]
pub struct Seen { pub sleeps: u32, pub busy: u32, pub holds: u32, pub off: bool }

const PROVIDERS: [(u32, u64, u64); 3] = [(1, wire::MECH_CPU_CAP | wire::MECH_THERMAL_SHUTDOWN, 125), (2, wire::MECH_RUNTIME_PM, 0), (3, wire::MECH_DISPLAY, 0)];
/// How far the clock may move within one turn of either side.
const SLACK: u64 = 1_000;

fn event(kind: u32, client: u32, token: u64, a: u64, b: u64, name: &str) -> Event {
    let mut n = [0; wire::NAME];
    wire::set_name(&mut n, name);
    Event { kind, client, token, a, b, name: n }
}

impl Kernel {
    fn new(wild: bool) -> Kernel {
        let ctl = u64::from_str_radix(host::last_line().strip_prefix("powerd: ctl 0x").expect("powerd did not name its control block"), 16).unwrap() as *mut Ctl;
        Kernel { ctl, ev_wr: 0, out_rd: 0, backlog: VecDeque::new(), wild, rate: Rate::new(), tickets: 0, wishes: BTreeMap::new(), clients: BTreeMap::new(),
            holds: BTreeMap::new(), providers: BTreeMap::new(), devices: BTreeMap::new(), generation: 0, runtime_pm: true, sleep: None, token: 0, patience: 20_000, limited: false,
            seq: 0, minute: 0, seen: Seen::default() }
    }
    // SAFETY (all of these): powerd mapped the block and its rings, and one thread runs both sides in turns.
    fn ctl(&self) -> Ctl { unsafe { core::ptr::read_volatile(self.ctl) } }

    fn post(&mut self, e: Event) { self.backlog.push_back(e); self.flush(); }
    fn flush(&mut self) {
        while let Some(&e) = self.backlog.front() {
            let c = self.ctl();
            if self.ev_wr.wrapping_sub(c.ev_rd) >= wire::SLOTS as u32 { break; }
            unsafe { core::ptr::write((c.ev_addr as *mut Event).add(self.ev_wr as usize % wire::SLOTS), e) };
            self.ev_wr = self.ev_wr.wrapping_add(1);
            unsafe { core::ptr::write_volatile(&raw mut (*self.ctl).ev_wr, self.ev_wr) };
            self.backlog.pop_front();
        }
    }

    /// powerd's answers so far.
    fn read(&mut self) {
        let c = self.ctl();
        assert!(c.out_wr.wrapping_sub(self.out_rd) <= wire::SLOTS as u32, "more answers than the ring holds");
        while self.out_rd != c.out_wr {
            let o: Out = unsafe { core::ptr::read((c.out_addr as *const Out).add(self.out_rd as usize % wire::SLOTS)) };
            self.out_rd = self.out_rd.wrapping_add(1);
            let order = Order::read(&o, wire::VERSION).unwrap_or_else(|| panic!("the kernel makes nothing of a record: kind {} a {} b {}", o.kind, o.a, o.b));
            sound(&order);
            self.carry_out(order);
        }
        unsafe { core::ptr::write_volatile(&raw mut (*self.ctl).out_rd, self.out_rd) };
        self.flush();
    }

    fn carry_out(&mut self, order: Order) {
        let now = host::now();
        match order {
            Order::Sleep { secs, reason, why } => {
                if !self.wild && !self.limited && (reason == wire::REASON_IDLE || reason == wire::REASON_DARK_WAKE) {
                    let held = self.holds.values().find(|h| h.kind == wire::KIND_IDLE && h.until > now + SLACK && h.since + SLACK < now);
                    assert!(held.is_none(), "an idle sleep, with a hold of pid {} on it", held.unwrap().pid);
                }
                self.begin(secs, reason, why);
            }
            Order::Answer { token, .. } => {
                let Some(s) = self.sleep.take_if(|s| s.token == token) else { assert!(self.wild, "an answer to no notice: {token}"); return };
                if !self.wild {
                    let early = now + SLACK < s.since + s.patience;
                    for (pid, (_, done)) in &s.told {
                        assert!(*done || !early, "sleep allowed after {} ms, without waiting for pid {pid}", now - s.since);
                    }
                }
                self.seen.sleeps += 1;
                self.post(event(wire::EV_WILL_POWER_ON, 0, 0, 0, 0, ""));
                self.post(event(wire::EV_HAS_POWERED_ON, 0, 0, wire::WAKE_FULL, token % 5, ""));
            }
            Order::Notify { client, phase, seq } => {
                if self.wild { return; }
                assert!(self.clients.get(&client) == Some(&false), "a notice to pid {client}, which powerd was told is gone");
                if phase == wire::PHASE_WILL_SLEEP { self.sleep.as_mut().expect("a sleep notice without a sleep").told.insert(client, (seq, false)); }
            }
            Order::Reply { client, ticket, value } => {
                let Some((pid, wish)) = self.wishes.remove(&ticket) else { assert!(self.wild, "an answer to nobody: ticket {ticket}"); return };
                assert!(self.wild || pid == client, "pid {client} gets the answer to pid {pid}");
                match (wish, value) {
                    (Wish::Hold(kind, ms), Ok(id)) => { self.seen.holds += 1; self.holds.insert(id, Hold { pid, kind, since: now, until: if ms == 0 { u64::MAX } else { now + ms } }); }
                    (Wish::Release(id), Ok(_)) => { let h = self.holds.remove(&id); assert!(self.wild || h.is_some_and(|h| h.pid == pid), "pid {pid} released a hold that is not its own"); }
                    _ => {}
                }
            }
            Order::Policy { provider, request, generation, mechanisms, want } => {
                let want = want.expect("a policy request that makes no sense");
                let Some(p) = self.providers.get_mut(&provider) else { assert!(self.wild, "a request to provider {provider}, which is not there"); return };
                self.generation = self.generation.max(generation);
                p.asked = p.asked.max(generation);
                if let Some(on) = want.runtime_pm { self.runtime_pm = on; }
                let (result, done) = match self.rate.work(now) {
                    Turn::Busy { .. } => { self.seen.busy += 1; (wire::PROV_BUSY, 0) }
                    Turn::Go if generation < p.done => (wire::PROV_STALE, 0),
                    Turn::Go => { p.done = generation; (wire::PROV_OK, mechanisms) }
                };
                self.post(Event { kind: wire::EV_PROVIDER_ACK, client: provider, token: request, a: generation, b: result | done << 8, name: want.encode() });
            }
            Order::Device { device, request, action, arg } => {
                let Some(d) = self.devices.get_mut(&device) else { assert!(self.wild, "a decision on device {device:#x}, which is not there"); return };
                assert!((wire::DEV_SUSPEND..=wire::DEV_IDLE).contains(&action));
                let result = match self.rate.work(now) {
                    Turn::Busy { .. } => { self.seen.busy += 1; wire::PROV_BUSY }
                    Turn::Go => {
                        match action { wire::DEV_SUSPEND => d.flags |= wire::DS_SUSPENDED, wire::DEV_RESUME => d.flags &= !wire::DS_SUSPENDED, _ => d.idle = Some(arg) }
                        wire::PROV_OK
                    }
                };
                let flags = d.flags;
                self.post(event(wire::EV_DEVICE_ACK, device, request, result, flags, ""));
            }
            Order::Shutdown { .. } => self.seen.off = true,
            Order::Note { code, arg, subject } => {
                self.rate.note(now);
                assert!(wire::note_render(code, arg, subject, &mut String::new()), "a notice with no sentence: {code} {arg} {subject:?}");
            }
        }
    }

    fn begin(&mut self, secs: u64, reason: u64, why: &str) {
        if self.sleep.is_some() { return; }
        self.token += 1;
        self.post(event(wire::EV_WILL_SLEEP, 0, self.token, reason, secs, why));
        self.sleep = Some(Sleep { token: self.token, since: host::now(), patience: self.patience, told: BTreeMap::new() });
    }

    fn setting(&mut self, key: usize, value: u64) {
        let (k, lo, hi, _) = wire::SETTINGS[key];
        let v = lo + value % (hi - lo + 1);
        if k == "hookdeadline" { self.patience = v * 1000; }
        if k == "assertionmax" && v != 0 { self.limited = true; }
        self.post(event(wire::EV_SETTING, 0, 0, v, 0, k));
    }

    fn device(&mut self, id: u32, parent: u32, flags: u64, name: &str) {
        if self.devices.len() >= wire::DEVICES_MAX && !self.devices.contains_key(&id) { return; }
        self.devices.entry(id).or_default().flags = flags;
        self.post(event(wire::EV_DEVICE, id, 0, parent as u64, flags, name));
    }

    fn request(&mut self, pid: u32, op: u64, arg: u64, b: u64, name: [u8; wire::NAME], wish: Wish) {
        if *self.clients.entry(pid).or_insert(false) { return; }
        self.tickets += 1;
        if op != wire::REQ_ACK { self.wishes.insert(self.tickets, (pid, wish)); }
        self.post(Event { kind: wire::EV_REQUEST, client: pid, token: self.tickets, a: op | arg << 8, b, name });
    }

    /// The status text: lines a terminal shows as they are, and the right number of holds.
    fn status(&self) {
        let c = self.ctl();
        assert!(c.status_len as usize <= wire::STATUS_MAX);
        let text = String::from_utf8_lossy(unsafe { core::slice::from_raw_parts(c.status_addr as *const u8, c.status_len as usize) }).into_owned();
        assert!(!text.chars().any(|c| c != '\n' && wire::hidden(c)), "a status text with a hidden character: {text:?}");
        if self.wild { return; }
        let said: usize = text.split("\nassertions ").nth(1).and_then(|l| l.split(' ').next()).and_then(|n| n.parse().ok()).expect("no line on assertions");
        let now = host::now();
        let least = if self.limited { 0 } else { self.holds.values().filter(|h| h.until > now + SLACK).count() };
        let most = self.holds.len();
        assert!((least..=most).contains(&said), "{said} holds in the status, {least} to {most} there");
    }
}

/// What every order must be, whoever sent the record.
fn sound(o: &Order) {
    let plain = |s: &str| s.len() <= wire::NAME && !s.chars().any(wire::hidden);
    match *o {
        Order::Answer { .. } | Order::Device { .. } => {}
        Order::Sleep { secs, reason, why } => assert!(secs <= wire::SLEEP_MAX_SECS && reason <= wire::REASON_REQUESTED && plain(why) && !why.is_empty()),
        Order::Notify { phase, .. } => assert!((wire::PHASE_WILL_SLEEP..=wire::PHASE_POWERED_ON_DARK).contains(&phase)),
        Order::Reply { value, .. } => match value { Ok(v) => assert!(!host::sysabi::is_error(v)), Err(e) => assert!((1..=4095).contains(&e)) },
        Order::Policy { mechanisms, want, .. } => {
            assert!(mechanisms & !wire::MECH_ALL == 0);
            if let Some(w) = want { assert!(w.cpu_cap.is_none_or(|c| c <= 100) && w.display_idle_ms.is_none_or(|d| d <= 86_400_000) && wire::Observed::decode(&w.encode()) == Some(w)); }
        }
        Order::Shutdown { why, .. } => assert!(plain(why) && !why.is_empty()),
        Order::Note { code, arg, subject } => {
            let mut t = String::new();
            let ok = wire::note_render(code, arg, subject, &mut t);
            assert!(ok != t.is_empty() && !t.chars().any(wire::hidden) && t.len() < 128);
        }
    }
}

/// Records of any content, read as the kernel reads them, at any time.
pub fn records(data: &[u8]) -> usize {
    let mut b = Bytes { b: data, at: 0 };
    let (mut rate, mut now, mut from, mut done, mut orders) = (Rate::new(), 0u64, 0u64, 0u32, 0);
    while b.left() {
        let head = b.u8();
        now += (head as u64 >> 4) * 40;
        // A kind that is known, most of the time; the values are small or anything.
        let small = head & 8 != 0;
        let v = |b: &mut Bytes| if small { b.u8() as u64 } else { b.u64() };
        let o = Out { kind: b.u8() as u32 % 11, client: v(&mut b) as u32, token: v(&mut b), a: v(&mut b), b: v(&mut b), text: b.name() };
        let version = (head & 3) as u32 + 1;
        let Some(order) = Order::read(&o, version) else { continue };
        orders += 1;
        sound(&order);
        assert!(version >= 2 || !matches!(order, Order::Policy { .. } | Order::Shutdown { .. } | Order::Note { .. }));
        assert!(version >= 3 || !matches!(order, Order::Device { .. }));
        if rate.work(now) == Turn::Go {
            if now >= from + 1000 { from = now; done = 0; }
            done += 1;
            assert!(done <= 2 * wire::WORK_PER_SEC, "{done} pieces of work within a second");
        }
    }
    orders
}

thread_local! { static KERNEL: RefCell<Option<Kernel>> = const { RefCell::new(None) }; }
fn k<R>(f: impl FnOnce(&mut Kernel) -> R) -> R { KERNEL.with_borrow_mut(|k| f(k.as_mut().expect("no kernel"))) }
/// powerd waits for room among its answers: the kernel reads them.
fn read_on() { k(Kernel::read); }

/// `ms` go by, with powerd having its turns when it asked for them.
fn pass(d: &mut Daemon, ms: u64) {
    let end = host::now() + ms;
    loop {
        let next = powerd::turn(d);
        assert!((1..=1000).contains(&next));
        let now = host::now();
        let settled = k(|k| {
            k.read();
            k.status();
            if let Some(s) = k.sleep.as_ref().filter(|_| !k.wild) { assert!(now - s.since <= wire::SLEEP_DEADLINE_MS, "a sleep notice without an answer for {} ms", now - s.since); }
            // (The status text is up to five seconds old.)
            k.holds.retain(|_, h| h.until.saturating_add(5_000 + SLACK) > now);
            let settled = k.ctl().ev_rd == k.ev_wr && k.backlog.is_empty();
            assert!(!settled || k.wild || k.wishes.is_empty(), "a request without an answer");
            settled
        });
        // The kernel's own answers are read at once: it woke powerd.
        if !settled { continue; }
        if now >= end { break; }
        host::advance(next.min(end - now));
    }
}

fn telemetry(b: &mut Bytes) -> Telemetry {
    let x = b.u8();
    let c = |v: u8| v as i32 * 500;
    match b.u8() % 6 {
        0 => Telemetry::Ac { online: x & 1 != 0 },
        1 => Telemetry::Battery { percent: x % 101, state: b.u8() % 5, critical: x & 128 != 0, health: None, minutes: None },
        2 => Telemetry::Thermal { temp_mc: c(x), passive_mc: (x & 1 != 0).then_some(80_000), critical_mc: (x & 2 != 0).then_some(c(b.u8()).max(80_001)) },
        3 => Telemetry::Fan { present: x & 1 != 0, rpm: Some(x as u32 * 20) },
        4 => Telemetry::Lid { open: x & 1 != 0 },
        _ => Telemetry::Button { which: 1 + x % 2 },
    }
}

/// One life of powerd. `wild`: the kernel's events have any content.
pub fn run(data: &[u8], wild: bool) -> Seen {
    KERNEL.set(None);
    host::start(read_on);
    host::advance(5_000);
    let mut d = powerd::start();
    KERNEL.set(Some(Kernel::new(wild)));
    let mut b = Bytes { b: data, at: 0 };
    k(|k| {
        k.post(event(wire::EV_SOURCE, 0, 0, 0, 0, ""));
        for (id, caps, step) in PROVIDERS {
            k.providers.insert(id, Provider::default());
            k.post(event(wire::EV_PROVIDER, id, 0, caps, wire::PROVIDER_VERSION | step << 16, "kernel"));
        }
        // A machine with a few devices, or with as many as there may be.
        for i in 0..if b.u8() & 1 != 0 { wire::DEVICES_MAX as u32 } else { 3 } {
            let f = b.u8() as u64;
            k.device(i << 3, if i % 7 == 6 { (i - 1) << 3 } else { wire::DEVICE_ROOT }, f | wire::ds_class_bits([0x02, 0x04, 0x06, 0x0C][i as usize % 4], (f >> 6) as u8), &format!("00:{i:02x}.0 part"));
        }
    });
    pass(&mut d, 1);
    while b.left() && host::now() < 100_000_000 && !k(|k| k.seen.off) {
        let op = b.u8();
        let pid = 10 + (op >> 4) as u32;
        match op & 15 {
            0 => { let ms = b.below(65_536) as u64; pass(&mut d, ms); }
            // A client in a hurry: a display hold, on and off.
            15 => for _ in 0..b.u8() % 40 {
                let mut n = [0; wire::NAME];
                wire::set_name(&mut n, "film");
                k(|k| k.request(pid, wire::REQ_ASSERT, wire::KIND_DISPLAY, 0, n, Wish::Hold(wire::KIND_DISPLAY, 0)));
                pass(&mut d, 0);
                k(|k| if let Some((&id, _)) = k.holds.iter().next_back().filter(|(_, h)| h.pid == pid) { k.request(pid, wire::REQ_RELEASE, 0, id, n, Wish::Release(id)); });
                pass(&mut d, 0);
            },
            // One that ends. The kernel hands over everything it asked for first.
            7 => {
                pass(&mut d, 0);
                k(|k| if k.clients.get(&pid) == Some(&false) {
                    k.clients.insert(pid, true);
                    k.holds.retain(|_, h| h.pid != pid);
                    if let Some(t) = k.sleep.as_mut().and_then(|s| s.told.get_mut(&pid)) { t.1 = true; }
                    k.post(event(wire::EV_DIED, pid, 0, 0, 0, ""));
                });
                pass(&mut d, 0);
            }
            _ => k(|k| k.happens(op, pid, &mut b)),
        }
        if k(|k| k.backlog.len()) > 200 { pass(&mut d, 0); }
    }
    // Everyone is quiet for a while: whatever powerd decided has been carried out by now.
    pass(&mut d, 30_000);
    drop(d);
    let k = KERNEL.take().expect("no kernel");
    host::stop();
    if !wild {
        for (id, p) in &k.providers { assert!(p.done == k.generation && p.asked == k.generation, "provider {id} is at generation {}, asked for {}, of {}", p.done, p.asked, k.generation); }
        for (id, x) in &k.devices {
            let (class, sub) = wire::ds_class(x.flags);
            if x.flags & wire::DS_PM == 0 || x.flags & wire::DS_BRIDGE != 0 || matches!((class, sub), (0x03 | 0x06, _) | (0x0C, 0x05)) { continue; }
            if x.flags & wire::DS_UNCLAIMED != 0 { assert_eq!(x.flags & wire::DS_SUSPENDED != 0, k.runtime_pm, "device {id:#x}, which no driver has: asleep, and what the policy says"); }
            else if (class, sub) == (0x04, 0x03) { assert_eq!(x.idle.is_some_and(|ms| ms > 0), k.runtime_pm, "sound device {id:#x} sleeps when idle ({:?}), and what the policy says", x.idle); }
        }
    }
    k.seen
}

impl Kernel {
    /// One thing that happens on the machine.
    fn happens(&mut self, op: u8, pid: u32, b: &mut Bytes) {
        match op & 15 {
            1 | 2 => {
                let (kind, ms) = (b.below(3) as u64, b.u8() as u64 * 100);
                let mut name = b.name();
                if op & 1 != 0 { wire::set_name(&mut name, "work"); }
                self.request(pid, wire::REQ_ASSERT, kind, ms, name, Wish::Hold(kind, ms));
            }
            3 => { let id = self.holds.keys().nth(b.u8() as usize % self.holds.len().max(1)).copied().unwrap_or(1); self.request(pid, wire::REQ_RELEASE, 0, id, [0; wire::NAME], Wish::Release(id)); }
            4 => {
                let on = b.u8() & 3 != 0;
                self.request(pid, wire::REQ_HOOK, 0, on as u64, [0; wire::NAME], Wish::Other);
                if let Some(t) = self.sleep.as_mut().and_then(|s| s.told.get_mut(&pid)).filter(|_| !on) { t.1 = true; }
            }
            5 => {
                let said = b.u8() as u64;
                let seq = self.sleep.as_mut().and_then(|s| s.told.get_mut(&pid)).map_or(said, |t| if said > 8 { t.1 = true; t.0 } else { t.0 + 1 + said });
                self.request(pid, wire::REQ_ACK, 0, seq, [0; wire::NAME], Wish::Other);
            }
            6 => { let secs = b.below(700) as u64; self.request(pid, wire::REQ_SLEEP, 0, secs, b.name(), Wish::Other); }
            8 | 9 => {
                self.seq += 1;
                let set: Vec<Telemetry> = (0..1 + b.below(4)).map(|_| telemetry(b)).collect();
                let n = set.len() as u8;
                for (i, t) in set.into_iter().chain([Telemetry::End { count: n }]).enumerate() {
                    self.post(Event { kind: wire::EV_TELEMETRY, client: 0, token: self.seq, a: t.kind() | (i as u64) << 8, b: host::now(), name: t.encode() });
                }
            }
            10 => { self.minute = (self.minute + b.u8() as u64) % 1440; self.post(event(wire::EV_CLOCK, 0, 0, self.minute, host::now() / 60_000 + 1, "")); }
            11 => { let (s, w) = ((self.minute + b.u8() as u64 % 4) % 1440, b.below(1440) as u64); self.post(event(wire::EV_SCHEDULE, 0, 0, if s % 5 == 4 { wire::NO_SCHEDULE } else { s }, w, "")); }
            12 => { let i = b.below(wire::SETTINGS.len()); let v = b.below(65_536) as u64; self.setting(i, v); }
            13 => self.post(event(wire::EV_ACTIVITY, 0, 0, 0, 0, "")),
            _ if self.wild => { let e = Event { kind: b.u8() as u32 % 20, client: b.u8() as u32, token: if op & 16 != 0 { b.u64() } else { b.u8() as u64 }, a: b.u64(), b: b.u64(), name: b.name() }; self.post(e); }
            _ => {
                // A driver came or went.
                let (n, f) = (b.below(self.devices.len()), b.u8() as u64);
                let Some((&id, d)) = self.devices.iter().nth(n) else { return };
                self.device(id, wire::DEVICE_ROOT, d.flags >> 32 << 32 | f, "again");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Days with a random stream of clients, sensors and settings: machines sleep, the rate limit is met, and
    /// everything powerd promised holds. Then the same with events and records of any content.
    #[test]
    fn days_with_powerd() {
        let mut x = 0x2545_F491_4F6C_DD1Du64;
        let mut bytes = |n: usize| -> Vec<u8> { (0..n).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; (x >> 24) as u8 }).collect() };
        let mut all = Seen::default();
        for _ in 0..200 {
            let s = run(&bytes(600), false);
            all.sleeps += s.sleeps; all.busy += s.busy; all.holds += s.holds; all.off |= s.off;
            run(&bytes(600), true);
        }
        let orders: usize = (0..50).map(|_| records(&bytes(4000))).sum();
        println!("{all:?}, {orders} orders");
        assert!(all.sleeps > 100 && all.busy > 100 && all.holds > 200 && all.off && orders > 500, "{all:?}, {orders} orders");
    }
}
