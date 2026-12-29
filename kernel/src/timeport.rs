//! The time port: the kernel's side of the clock's daemon (`timed`, see `abi/timeipc.rs`).
//!
//! `timed` finds out what time it is; the kernel keeps the clock and the machine's clock chip and sets both by what `timed`
//! says. What comes from the network is not signed, so the kernel holds it to limits: nothing is taken from a server
//! nobody asked for, and no time before this system was written. initd starts `timed`; without it the chip's time
//! counts, as before.
use crate::proc::{self, sysabi};
use crate::{rtc, settings};
use aurora_gfx::intl::zones;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

#[path = "../../abi/timeipc.rs"]
#[allow(dead_code)]
pub mod ipc;

pub const TIME_UID: u32 = 910;
const _: () = assert!(ipc::MAX_NETWORK_ERROR_MS == netproto::ntp::DISTANCE_MAX_MS);
/// The daemon's heap (64 KiB) with room to spare.
const MAP_LIMIT_PAGES: u64 = 64;
/// The times the clock can be set to, in seconds since 1970: from the year this was written to the last one the clock chip
/// can keep (it has two digits for the year).
const EARLIEST: u64 = 1_767_225_600;
const LATEST: u64 = 4_102_444_799;
/// A change of at least this much is a security event: files, certificates and the logs are dated by the clock.
const AUDITED_MS: u64 = 60_000;
/// Without an IPv4 address the network may have only IPv6; after this the server is asked all the same.
const NO_IPV4_MS: u64 = 60_000;

fn now_ms() -> u64 { crate::arch::idt::TICKS.load(Ordering::Relaxed) * 10 }

/// Who set the clock last.
struct Set { by: String, at_ms: u64, error_ms: u64 }
struct Manual { pid: u32, start: u64, deadline: u64, who: String }

/// The lock rule: `PORT` is a leaf (docs/KERNEL-INVARIANTS.md §1): nothing is called while it is held.
struct Port {
    pid: u32,
    /// The server `timed` was told of (empty: none).
    told: String,
    /// Observed configuration and the generation last successfully sent.
    desired: String,
    generation: u64,
    sent: u64,
    set: Option<Set>,
    /// When the server is asked next, and what went wrong the last time.
    next_ms: u64,
    why: String,
    /// The last time it said was one that cannot be.
    absurd: bool,
    /// The time an administrator asked for, until `timed` says it, and who that was.
    by_hand: Option<Manual>,
}
static PORT: crate::klock::Mutex<Port> = crate::klock::Mutex::new(Port { pid: 0, told: String::new(), desired: String::new(), generation: 0, sent: 0, set: None, next_ms: 0, why: String::new(), absurd: false, by_hand: None });
/// The machine slept: the server is asked at once.
static SLEPT: AtomicBool = AtomicBool::new(false);
pub fn slept() { SLEPT.store(true, Ordering::Release); }

/// The `timed` initd started last (0: none).
static PID: AtomicU32 = AtomicU32::new(0);
pub fn pid() -> u32 { PID.load(Ordering::Relaxed) }

/// initd starts `timed` (its `timed` unit), under its own account and sandbox. A running one is the one a restarted initd gets.
pub fn spawn_for_init() -> Result<u32, String> {
    let running = pid();
    if running != 0 && proc::alive(running) {
        crate::serial::write_line(&format!("[ ok ] clock: initd took over the running timed (pid {})", running));
        return Ok(running);
    }
    let image = crate::PROGRAMS.iter().find(|(n, _)| *n == "timed").map(|(_, i)| *i).ok_or_else(|| String::from("timed is not installed"))?;
    let pid = proc::spawn_held("timed", image, TIME_UID, "time")?;
    // Files for the call itself only: the time account has none (see `calls::net_service`).
    proc::sandbox(pid, sysabi::ALLOW_CONSOLE | sysabi::ALLOW_MEMORY | sysabi::ALLOW_IPC | sysabi::ALLOW_FILES | sysabi::ALLOW_NET, None);
    proc::set_map_limit(pid, MAP_LIMIT_PAGES);
    proc::mark_port(pid);
    PID.store(pid, Ordering::Relaxed);
    Ok(pid)
}

/// An administrator sets the clock to `unix` seconds since 1970.
pub fn set_by_hand(unix: u64, who: &str) -> Result<(), String> {
    if settings::time_server().is_some() { return Err(String::from("the network sets the clock; `config set network-time off` comes first")); }
    if !(EARLIEST..=LATEST).contains(&unix) { return Err(String::from("the clock goes from 2026 to 2099")); }
    let pid = pid();
    if pid == 0 || !proc::alive(pid) { return Err(String::from("the clock's service (timed) is not running")); }
    let now = now_ms();
    let Some(start) = unix.checked_mul(1000).and_then(|ms| ms.checked_sub(now)) else {
        return Err(String::from("the requested time predates the boot epoch"));
    };
    let mut m = Vec::from([ipc::MSG_SET]);
    m.extend_from_slice(&unix.to_le_bytes());
    m.extend_from_slice(&now.to_le_bytes());
    if !proc::kernel_send(pid, &m) {
        return Err(String::from("the clock's service (timed) is busy; try again in a moment"));
    }
    PORT.lock().by_hand = Some(Manual { pid, start, deadline: now.saturating_add(ipc::MANUAL_DEADLINE_MS), who: String::from(who) });
    Ok(())
}

/// Asks the server now.
pub fn ask() -> Result<(), String> {
    if settings::time_server().is_none() { return Err(String::from("the network does not set the clock; `config set network-time on` makes it")); }
    let pid = pid();
    if PORT.lock().told.is_empty() { return Err(String::from("the network is not up")); }
    if proc::kernel_send(pid, &[ipc::MSG_ASK]) { Ok(()) } else { Err(String::from("the clock's service (timed) is not running")) }
}

/// What set the clock last, and when: `by time.example, 3 min ago`. None while it is the chip's time.
pub fn set_text() -> Option<String> {
    let p = PORT.lock();
    p.set.as_ref().map(|s| format!("by {}, {} ago", if s.by.is_empty() { "hand" } else { &s.by }, span(now_ms().saturating_sub(s.at_ms))))
}

/// What went wrong when the server was asked last; empty if nothing did.
pub fn trouble() -> String { PORT.lock().why.clone() }

fn span(ms: u64) -> String {
    match ms / 1000 {
        0 if ms > 0 => format!("{} ms", ms),
        0 => String::from("a moment"),
        s @ 1..=119 => format!("{} s", s),
        s @ 120..=7_199 => format!("{} min", s / 60),
        s @ 7_200..=172_799 => format!("{} h {} min", s / 3600, s / 60 % 60),
        s => format!("{} days", s / 86_400),
    }
}

/// `clock` in the shell.
pub fn status() -> Vec<String> {
    let mut v = Vec::new();
    let t = rtc::local();
    v.push(format!("  now      {}:{:02} ({})", t.iso(), t.second, settings::zone_text()));
    let error = PORT.lock().set.as_ref().map(|s| s.error_ms);
    v.push(match (set_text(), error) {
        (Some(t), Some(e)) => format!("  set      {}, to within {}", t, span(e)),
        _ => String::from("  set      by the computer's own clock"),
    });
    let server = settings::time_server();
    let p = PORT.lock();
    v.push(match server {
        None => String::from("  network  does not set the clock (`config set network-time on`)"),
        Some(s) if p.told.is_empty() => format!("  network  {}, once the network is up", s),
        Some(s) => {
            let next = span(p.next_ms.saturating_sub(now_ms()));
            if !p.why.is_empty() { format!("  network  {}: {}; asked again in {}", s, p.why, next) } else if p.next_ms == 0 { format!("  network  {}, asked now", s) } else { format!("  network  {}, asked again in {}", s, next) }
        }
    });
    v
}

/// One pass of the main loop: tells `timed` which server to ask, if any, and sets the clock by what it says.
pub fn poll(s: &mut crate::Sess) {
    let pid = pid();
    if pid == 0 { return; }
    if !proc::alive(pid) {
        PID.store(0, Ordering::Relaxed);
        let mut p = PORT.lock();
        p.pid = 0; p.told.clear(); p.desired.clear(); p.sent = 0; p.by_hand = None;
        return;
    }
    let up = s.host.hw.nic.as_ref().is_some_and(|n| n.ip != [0; 4] || now_ms() >= NO_IPV4_MS);
    let configured = settings::time_server();
    let manual_allowed = configured.is_none();
    let server = configured.filter(|_| up).unwrap_or_default();
    let (new, send, generation) = {
        let mut p = PORT.lock();
        let new = p.pid != pid;
        if new || server != p.desired {
            p.pid = pid;
            p.desired = server.clone();
            // Invalidate old samples immediately, even when the mailbox is full.
            p.generation = p.generation.wrapping_add(1).max(1);
            p.sent = 0;
            p.told.clear();
            p.next_ms = 0; p.why.clear(); p.absurd = false;
        }
        if !manual_allowed || p.by_hand.as_ref().is_some_and(|m| m.pid != pid || now_ms() > m.deadline) {
            p.by_hand = None;
        }
        (new, p.sent != p.generation, p.generation)
    };
    if new {
        klog!("[ ok ] clock: timed (pid {}, uid {}, console/memory/messages/network only) started by initd", pid, TIME_UID);
    }
    if send {
        let mut m = Vec::from([ipc::MSG_SERVER]);
        m.extend_from_slice(&generation.to_le_bytes());
        m.extend_from_slice(server.as_bytes());
        // A full mailbox: the next pass tries again; no old sample is accepted.
        if proc::kernel_send(pid, &m) {
            let mut p = PORT.lock();
            if p.pid == pid && p.generation == generation { p.told = server.clone(); p.sent = generation; }
        }
    }
    if SLEPT.swap(false, Ordering::AcqRel) && !server.is_empty() {
        let ready = { let p = PORT.lock(); p.sent == generation };
        if !ready || !proc::kernel_send(pid, &[ipc::MSG_ASK]) { SLEPT.store(true, Ordering::Release); }
    }
    for l in proc::take_lines(pid) {
        if let Some(r) = l.strip_prefix(ipc::LINE_SET) { said(s, r, &server); }
        else if let Some(r) = l.strip_prefix(ipc::LINE_WAIT) {
            let Some((gen, rest)) = r.split_once(' ') else { continue };
            let Ok(gen) = gen.parse::<u64>() else { continue };
            let current = { let p = PORT.lock(); ipc::current_server(p.generation, p.sent, &p.desired, &server, gen) };
            if !current { continue; }
            let (ms, why) = rest.split_once(' ').unwrap_or((rest, ""));
            // `timed` takes any time; the limits are the kernel's.
            let why = if why.is_empty() && PORT.lock().absurd { "it says a time that cannot be" } else { why };
            let why: String = why.chars().filter(|c| (' '..='~').contains(c)).take(80).collect();
            let was = {
                let mut p = PORT.lock();
                p.next_ms = now_ms().saturating_add(ms.parse::<u64>().unwrap_or(0).min(48 * 3600 * 1000));
                core::mem::replace(&mut p.why, why.clone())
            };
            // The same trouble again is said once.
            if !why.is_empty() && why != was && !PORT.lock().absurd { klog!("[warn] clock: {}: {}; the clock stays as it is", server, why); }
        } else { crate::serial::write_line(&l); }
    }
}

/// `timed` says what time it is: `<generation> <start> <error> <who>`.
fn said(s: &mut crate::Sess, r: &str, server: &str) {
    let mut f = r.splitn(4, ' ');
    let (Some(gen), Some(start), Some(error_ms), Some(who)) = (f.next().and_then(|x| x.parse::<u64>().ok()),
        f.next().and_then(|x| x.parse::<u64>().ok()), f.next().and_then(|x| x.parse::<u64>().ok()), f.next()) else { return };
    let now = now_ms();
    let Some(ms) = start.checked_add(now) else { return };
    let unix = ms / 1000;
    let person = if who == ipc::BY_HAND {
        // Exact one-shot authorization tied to this daemon; neither a failed
        // send nor a superseded request authorizes a later clock change.
        if gen != 0 || settings::time_server().is_some() { return; }
        let mut p = PORT.lock();
        if !p.by_hand.as_ref().is_some_and(|m| m.pid == p.pid && ipc::manual_matches(m.start, m.deadline, now, start, error_ms)) { return; }
        p.by_hand.take().map(|m| m.who)
    } else {
        if error_ms > ipc::MAX_NETWORK_ERROR_MS || who != server { return; }
        let current = { let p = PORT.lock(); ipc::current_server(p.generation, p.sent, &p.desired, who, gen) };
        if !current { return; }
        None
    };
    if !(EARLIEST..=LATEST).contains(&unix) || ms.saturating_add(500) / 1000 > LATEST {
        let t = zones::civil(unix.min(i64::MAX as u64) as i64, 0);
        klog!("[warn] clock: {} says it is {:04}-{:02}-{:02}, which it cannot be; the clock stays as it is", who, t.year, t.month, t.day);
        PORT.lock().absurd = true;
        return;
    }
    let off = rtc::set(start);
    let first = {
        let mut p = PORT.lock();
        p.absurd = false;
        let by = if person.is_some() { String::new() } else { String::from(who) };
        p.set.replace(Set { by: by.clone(), at_ms: now_ms(), error_ms }).is_none_or(|was| was.by != by)
    };
    let by = person.as_deref().unwrap_or(who);
    let moved = format!("{} {}", span(off.unsigned_abs()), if off >= 0 { "forward" } else { "back" });
    if first || off.unsigned_abs() >= 1000 { klog!("[ ok ] clock: set {} by {}, to within {}", moved, by, span(error_ms)); }
    if person.is_some() || off.unsigned_abs() >= AUDITED_MS { s.audit(Some(person.as_deref().unwrap_or("time")), &format!("clock set {} by {}", moved, by)); }
}
