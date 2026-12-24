//! The kernel's side of `acpid`, the ACPI power-device daemon (protocol in `abi/acpiipc.rs`).
//!
//! Battery, AC adapter, lid, fan and thermal readings need the firmware's AML to be run. The kernel has no
//! AML interpreter, and none is added to ring 0. Instead `acpid` runs the interpreter in its own process:
//! - it gets copies of the DSDT and SSDTs and nothing else (console, memory and messages; no ports,
//!   physical memory or PCI);
//! - it prints its readings, which the kernel keeps for `power status` and the hardware check.
//!
//! An `acpid` that does not answer within `ANSWER_MS` (AML stuck in a loop, say) is ended. It is started
//! again at the next refresh, at most [`MAX_RESTARTS`] times; after that the readings stay "not available".
use crate::{proc, serial};
use crate::proc::sysabi;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

#[path = "../../abi/acpiipc.rs"]
#[allow(dead_code)]
mod ipc;

/// The account `acpid` runs under.
pub const ACPI_UID: u32 = 907;
/// Mappings `acpid` may hold (4 KiB pages): its heap (up to 32 MiB), the table blob (up to 4 MiB) and its
/// 1 MiB stack.
const MAP_LIMIT_PAGES: u64 = 10_240;
const START_WAIT_MS: u64 = 3_000;
pub const MAX_RESTARTS: u32 = 3;
/// Most reading lines kept from one answer.
const MAX_LINES: usize = 80;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase { Off, Waiting(u64), Idle(u64) }

struct Svc {
    pid: u32,
    phase: Phase,
    /// The last complete set of readings, and the one being received.
    lines: Vec<String>,
    pending: Vec<String>,
    problems: Vec<String>,
    restarts: u32,
    answers: u64,
    /// Why there are no readings, when there are none.
    why: String,
    /// Sleep requests from acpid not yet taken by the main loop.

    /// When a running acpid ended or was ended (0: never ran, or no restart wanted).
    down_at: u64,
    /// Telemetry records of the answer being received, and of the last complete one (checked by the kernel
    /// with the power port's decoder; acpid's are never passed on unchecked).
    tele_pending: Vec<Rec>,
    tele_acpid: Vec<Rec>,
    tele_at: u64,
    tele_seq: u64,
    tele_new: bool,
    tele_bad: u64,
    /// Readings made up for a test (`power inject`, test images only): (record, until when).
    injected: Vec<(Rec, u64)>,
}

/// A telemetry record: kind, index, flags, payload.
pub type Rec = (u64, u8, u64, [u8; crate::pwrport::ipc::NAME]);
/// Injected readings last this long unless cleared.
const INJECT_MS: u64 = 600_000;

static SVC: crate::klock::Mutex<Svc> = crate::klock::Mutex::new(Svc {
    pid: 0, phase: Phase::Off, lines: Vec::new(), pending: Vec::new(), problems: Vec::new(), restarts: 0, answers: 0,
    why: String::new(), down_at: 0,
    tele_pending: Vec::new(), tele_acpid: Vec::new(), tele_at: 0, tele_seq: 0, tele_new: false, tele_bad: 0, injected: Vec::new(),
});

/// One `tele <kind> <index> <flags> <hex payload>` line, checked: a record the decoder refuses is dropped.
fn parse_tele(t: &str) -> Option<Rec> {
    use crate::pwrport::ipc as w;
    let mut it = t.split(' ');
    let kind: u64 = it.next()?.parse().ok()?;
    let idx: u8 = it.next()?.parse().ok()?;
    let flags: u64 = it.next()?.parse().ok()?;
    let hex = it.next()?;
    if it.next().is_some() || hex.len() != w::NAME * 2 || flags & !(w::TF_UNREADABLE) != 0 || kind == w::TELE_END { return None; }
    let mut b = [0u8; w::NAME];
    for (i, v) in b.iter_mut().enumerate() { *v = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?; }
    w::Telemetry::decode(kind, &b)?;
    Some((kind, idx, flags, b))
}

/// The set to pass on: acpid's records with any injected ones in place of (or added to) theirs, ending
/// with the count record.
fn merged(s: &Svc) -> Vec<Rec> {
    use crate::pwrport::ipc as w;
    let mut v: Vec<Rec> = s.tele_acpid.iter().filter(|r| !s.injected.iter().any(|(i, _)| i.0 == r.0 && i.1 == r.1)).copied().collect();
    for (r, _) in &s.injected { v.push(*r); }
    v.truncate(w::TELE_SET_MAX - 1);
    v.push((w::TELE_END, 0, 0, w::Telemetry::End { count: v.len() as u8 }.encode()));
    v
}

/// A new telemetry set since the last call: (sequence, records, sample time).
pub fn take_telemetry() -> Option<(u64, Vec<Rec>, u64)> {
    let mut s = SVC.lock();
    let now = now_ms();
    let before = s.injected.len();
    s.injected.retain(|(_, until)| *until > now);
    if s.injected.len() != before { s.tele_seq += 1; s.tele_new = true; }
    if !core::mem::take(&mut s.tele_new) { return None; }
    Some((s.tele_seq, merged(&s), s.tele_at))
}

/// The last set again (a powerd that just started), under a new sequence number.
pub fn latest_telemetry() -> Option<(u64, Vec<Rec>, u64)> {
    let mut s = SVC.lock();
    if s.tele_seq == 0 { return None; }
    s.tele_seq += 1;
    Some((s.tele_seq, merged(&s), s.tele_at))
}

/// Test images: replace a reading (flagged as injected all the way to powerd's status), or clear them all.
pub fn inject(rec: Option<Rec>) {
    let mut s = SVC.lock();
    let now = now_ms();
    match rec {
        Some(mut r) => {
            r.2 |= crate::pwrport::ipc::TF_INJECTED;
            s.injected.retain(|(i, _)| !(i.0 == r.0 && i.1 == r.1));
            s.injected.push((r, now + INJECT_MS));
        }
        None => s.injected.clear(),
    }
    s.tele_at = now;
    s.tele_seq += 1;
    s.tele_new = true;
}

fn now_ms() -> u64 { crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::Relaxed) * 10 }

fn image() -> Option<&'static [u8]> { crate::PROGRAMS.iter().find(|(n, _)| *n == "acpid").map(|(_, i)| *i) }

/// The table blob: count, lengths, tables.
fn blob(tables: &[Vec<u8>]) -> Vec<u8> {
    let mut b = Vec::with_capacity(4 + tables.len() * 4 + tables.iter().map(|t| t.len()).sum::<usize>());
    b.extend_from_slice(&(tables.len() as u32).to_le_bytes());
    for t in tables { b.extend_from_slice(&(t.len() as u32).to_le_bytes()); }
    for t in tables { b.extend_from_slice(t); }
    b
}

/// Creates `acpid` held, under its own account (`acpi`) and sandbox, with its limits. Nothing of it runs yet.
fn prepare() -> Result<u32, String> {
    let image = image().ok_or_else(|| String::from("acpid is not installed"))?;
    let pid = proc::spawn_held("acpid", image, ACPI_UID, "acpi")?;
    proc::sandbox(pid, sysabi::ALLOW_CONSOLE | sysabi::ALLOW_MEMORY | sysabi::ALLOW_IPC, None);
    proc::set_map_limit(pid, MAP_LIMIT_PAGES);
    proc::mark_service(pid);
    Ok(pid)
}

/// An `acpid` initd started that has not been handed its tables yet (0: none).
static PENDING: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// initd starts `acpid` (its `acpid` unit): the kernel creates it held, under its own account and sandbox, and
/// the main loop hands it the tables on its next pass (or tells it there are none, and it ends). A running
/// `acpid` (initd started again after a failure) is the one the new initd gets. initd (checked by `proc`) is its
/// parent and hears when it ends.
pub fn spawn_for_init() -> Result<u32, String> {
    use core::sync::atomic::Ordering::Relaxed;
    let running = SVC.lock().pid;
    if running != 0 && proc::alive(running) {
        serial::write_line(&format!("[ ok ] acpi: initd took over the running acpid (pid {})", running));
        return Ok(running);
    }
    let pending = PENDING.load(Relaxed);
    if pending != 0 && proc::alive(pending) { return Ok(pending); }
    let pid = prepare()?;
    PENDING.store(pid, Relaxed);
    Ok(pid)
}

/// The running `acpid`, if any (for `services`).
pub fn acpid_pid() -> u32 { let p = SVC.lock().pid; if p != 0 && proc::alive(p) { p } else { 0 } }

/// Starts `acpid` and hands it the tables. Returns its pid.
fn launch(tables: &[Vec<u8>]) -> Result<u32, String> {
    if blob(tables).len() > ipc::MAX_BLOB { return Err(String::from("the AML tables are too large")); }
    let pid = prepare()?;
    proc::release(pid);
    handshake(pid, tables)
}

/// Hands a released `acpid` its tables and waits until it has them.
fn handshake(pid: u32, tables: &[Vec<u8>]) -> Result<u32, String> {
    let data = blob(tables);
    if data.len() > ipc::MAX_BLOB { let _ = proc::end(pid, 0, true); return Err(String::from("the AML tables are too large")); }
    let mut start = alloc::vec![ipc::MSG_START];
    start.extend_from_slice(&(data.len() as u32).to_le_bytes());
    if !proc::kernel_send(pid, &start) { let _ = proc::end(pid, 0, true); return Err(String::from("it did not take the start message")); }
    let t0 = now_ms();
    let mut buf = 0u64;
    while buf == 0 && proc::alive(pid) && now_ms().saturating_sub(t0) < START_WAIT_MS {
        proc::serve_memory_only(pid);
        for l in proc::take_lines(pid) {
            match l.strip_prefix("acpid: buf 0x") { Some(h) => buf = u64::from_str_radix(h.trim(), 16).unwrap_or(0), None => serial::write_line(&l) }
        }
        if buf == 0 { proc::doze(); }
    }
    if buf == 0 { if proc::alive(pid) { let _ = proc::end(pid, 0, true); } return Err(String::from("it did not answer")); }
    if !proc::poke(pid, buf, &data) { let _ = proc::end(pid, 0, true); return Err(String::from("the tables could not be copied to it")); }
    if !proc::kernel_send(pid, &[ipc::MSG_LOAD]) { let _ = proc::end(pid, 0, true); return Err(String::from("it did not take the load message")); }
    Ok(pid)
}

/// Starts `acpid` at boot if the firmware has AML tables.
pub fn start(acpi: Option<&crate::drivers::acpi::Acpi>) {
    let Some(a) = acpi.filter(|a| !a.aml.is_empty()) else {
        SVC.lock().why = String::from("the firmware has no AML tables");
        return;
    };
    if proc::init_managed() {
        serial::write_line(&format!("[ ok ] acpi: acpid is started and supervised by initd; {} table(s) wait for it", a.aml.len()));
        SVC.lock().why = String::from("acpid has not started yet");
        return;
    }
    match launch(&a.aml) {
        Ok(pid) => {
            serial::write_line(&format!("[ ok ] acpi: power devices read by acpid (pid {}, uid {}, console/memory/messages only, no hardware access): {} table(s)", pid, ACPI_UID, a.aml.len()));
            let mut s = SVC.lock();
            s.pid = pid;
            s.phase = Phase::Waiting(now_ms());
        }
        Err(e) => {
            serial::write_line(&format!("[warn] acpi: acpid did not start ({}); no battery or thermal readings", e));
            SVC.lock().why = format!("acpid did not start ({})", e);
        }
    }
}

/// True for `acpid`'s pid: its output is readings for this module, not text for the screen.
pub fn owns(pid: u32) -> bool { pid != 0 && SVC.lock().pid == pid }

/// One line `acpid` printed.
pub fn line(l: &str) {
    let mut s = SVC.lock();
    let Some(rest) = l.strip_prefix("acpid: ") else { return };
    if let Some(t) = rest.strip_prefix("tele ") {
        // acpid closes its set with an End record giving the count; the kernel writes its own End
        // after merging, so acpid's is only checked against the records that came before it.
        if t.starts_with(&format!("{} ", crate::pwrport::ipc::TELE_END)) {
            let count = t.split(' ').nth(3).and_then(|h| u8::from_str_radix(h.get(0..2)?, 16).ok());
            if count != Some(s.tele_pending.len() as u8) { s.tele_bad += 1; }
            return;
        }
        match parse_tele(t) {
            Some(r) if s.tele_pending.len() < crate::pwrport::ipc::TELE_SET_MAX - 1 => s.tele_pending.push(r),
            _ => s.tele_bad += 1,
        }
        return;
    }
    if rest.starts_with("done ") {
        s.tele_acpid = core::mem::take(&mut s.tele_pending);
        s.tele_at = now_ms();
        s.tele_seq += 1;
        s.tele_new = true;
        s.lines = core::mem::take(&mut s.pending);
        s.answers += 1;
        s.phase = Phase::Idle(now_ms());
        s.why.clear();
    } else if rest.starts_with("action ") {
        // acpid makes no decisions any more (powerd does); an old acpid's action lines are ignored.
        s.tele_bad += 1;
    } else if let Some(p) = rest.strip_prefix("problem ") {
        serial::write_line(&format!("[warn] acpi: acpid: {}", p));
        if s.problems.len() < 16 { s.problems.push(String::from(p)); }
    } else if rest.starts_with("loaded ") {
        serial::write_line(&format!("[ ok ] acpi: acpid {}", rest));
    } else if s.pending.len() < MAX_LINES {
        s.pending.push(rest.chars().filter(|c| !c.is_control()).collect());
    }
}

/// Ends `acpid` (pid `pid`) and notes why. `SVC` is a leaf lock: not held while `proc` is called.
fn stop(pid: u32, why: &str) {
    if pid != 0 && proc::alive(pid) { let _ = proc::end(pid, 0, true); }
    serial::write_line(&format!("[warn] acpi: acpid {}", why));
    let mut s = SVC.lock();
    if s.pid != pid { return; }
    s.pid = 0;
    s.phase = Phase::Off;
    s.pending.clear();
    s.why = format!("acpid {}", why);
    s.down_at = now_ms().max(1);
}

/// Called from the main loop: takes `acpid`'s lines, ends it if it hangs, asks for a refresh when due, and
/// restarts it after a failure. Its telemetry is taken with [`take_telemetry`].
pub fn poll(acpi: Option<&crate::drivers::acpi::Acpi>) {
    if proc::init_managed() {
        // initd started one: hand it the tables, or tell it there are none (it then ends cleanly).
        let pending = PENDING.swap(0, core::sync::atomic::Ordering::Relaxed);
        if pending != 0 && proc::alive(pending) {
            match acpi.filter(|a| !a.aml.is_empty()) {
                Some(a) => match handshake(pending, &a.aml) {
                    Ok(p) => {
                        serial::write_line(&format!("[ ok ] acpi: power devices read by acpid (pid {}, uid {}, console/memory/messages only, no hardware access): {} table(s), started by initd", p, ACPI_UID, a.aml.len()));
                        let mut s = SVC.lock();
                        s.pid = p;
                        s.phase = Phase::Waiting(now_ms());
                        s.down_at = 0;
                    }
                    // Ended by the failed start: initd sees it end and applies its policy.
                    Err(e) => serial::write_line(&format!("[warn] acpi: acpid from initd did not start ({})", e)),
                },
                None => {
                    let _ = proc::kernel_send(pending, &[ipc::MSG_START, 0, 0, 0, 0]);
                    serial::write_line("[ ok ] acpi: the firmware has no AML tables; acpid from initd was told so and ends");
                }
            }
        }
    }
    let pid = SVC.lock().pid;
    if pid != 0 { for l in proc::take_lines(pid) { line(&l); } }
    let now = now_ms();
    // Decided under the lock, done after it: `proc` takes the scheduler lock.
    enum Act { None, Stop(&'static str), Refresh, Restart }
    let alive = pid != 0 && proc::alive(pid);
    let managed = proc::init_managed();
    let act = {
        let mut s = SVC.lock();
        if s.pid != pid { Act::None } else { match s.phase {
            Phase::Waiting(_) | Phase::Idle(_) if !alive => Act::Stop("ended"),
            Phase::Waiting(since) if now.saturating_sub(since) > ipc::ANSWER_MS => Act::Stop("did not answer in time (AML stuck?); ended"),
            Phase::Idle(at) if now.saturating_sub(at) >= ipc::REFRESH_MS => Act::Refresh,
            // It was running and ended: start it again a refresh period later, a limited number of times.
            // Where initd runs it restarts acpid by its unit's policy; the kernel does not.
            Phase::Off if !managed && s.down_at != 0 && s.restarts < MAX_RESTARTS && now.saturating_sub(s.down_at) >= ipc::REFRESH_MS => {
                s.restarts += 1;
                s.down_at = 0;
                Act::Restart
            }
            _ => Act::None,
        } }
    };
    let restart = matches!(act, Act::Restart);
    match act {
        Act::Stop(why) => stop(pid, why),
        Act::Refresh => {
            if proc::kernel_send(pid, &[ipc::MSG_REFRESH]) { let mut s = SVC.lock(); if s.pid == pid { s.phase = Phase::Waiting(now); } }
            else { stop(pid, "did not take a refresh"); }
        }
        Act::Restart | Act::None => {}
    }
    if restart {
        if let Some(a) = acpi.filter(|a| !a.aml.is_empty()) {
            match launch(&a.aml) {
                Ok(p) => { serial::write_line(&format!("[ ok ] acpi: acpid started again (pid {})", p)); let mut s = SVC.lock(); s.pid = p; s.phase = Phase::Waiting(now_ms()); }
                Err(e) => serial::write_line(&format!("[warn] acpi: acpid did not start again ({})", e)),
            }
        }
    }
}

/// After a GPE (the firmware's way to say a lid, battery or temperature changed): read the devices soon rather
/// than at the next refresh.
pub fn kick() {
    let mut s = SVC.lock();
    if let Phase::Idle(at) = s.phase { s.phase = Phase::Idle(at.min(now_ms().saturating_sub(ipc::REFRESH_MS))); }
}

/// After a wake: read the devices again now (the battery and lid may have changed while asleep).
pub fn resumed() {
    let mut s = SVC.lock();
    if let Phase::Idle(_) = s.phase { s.phase = Phase::Idle(0); }
}

/// Lines for `power status`.
pub fn report() -> Vec<String> {
    let s = SVC.lock();
    let mut v = Vec::new();
    if s.lines.is_empty() {
        let why = if !s.why.is_empty() { s.why.clone() } else if s.pid != 0 { String::from("acpid is reading the devices") } else { String::from("acpid is not running") };
        v.push(format!("  acpi     no readings: {}", why));
    } else {
        for l in &s.lines { v.push(format!("  acpi     {}", l)); }
    }
    for p in &s.problems { v.push(format!("  acpi     problem: {}", p)); }
    v.push(format!("  acpi     telemetry: {} record(s) in the last set, set #{}, {} refused{}", s.tele_acpid.len(), s.tele_seq, s.tele_bad,
        if s.injected.is_empty() { String::new() } else { format!("; {} INJECTED reading(s) (test)", s.injected.len()) }));
    v
}
