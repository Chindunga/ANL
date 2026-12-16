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
    sleep: Option<String>,
    /// A thermal zone reached its critical temperature: the machine must power off.
    shutdown: Option<String>,
    /// When a running acpid ended or was ended (0: never ran, or no restart wanted).
    down_at: u64,
}

static SVC: crate::klock::Mutex<Svc> = crate::klock::Mutex::new(Svc {
    pid: 0, phase: Phase::Off, lines: Vec::new(), pending: Vec::new(), problems: Vec::new(), restarts: 0, answers: 0,
    why: String::new(), sleep: None, shutdown: None, down_at: 0,
});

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

/// Starts `acpid` and hands it the tables. Returns its pid.
fn launch(tables: &[Vec<u8>]) -> Result<u32, String> {
    let image = image().ok_or_else(|| String::from("acpid is not installed"))?;
    let data = blob(tables);
    if data.len() > ipc::MAX_BLOB { return Err(String::from("the AML tables are too large")); }
    let pid = proc::spawn_held("acpid", image, ACPI_UID, "acpi")?;
    proc::sandbox(pid, sysabi::ALLOW_CONSOLE | sysabi::ALLOW_MEMORY | sysabi::ALLOW_IPC, None);
    proc::set_map_limit(pid, MAP_LIMIT_PAGES);
    proc::mark_service(pid);
    proc::release(pid);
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
    if rest.starts_with("done ") {
        s.lines = core::mem::take(&mut s.pending);
        s.answers += 1;
        s.phase = Phase::Idle(now_ms());
        s.why.clear();
    } else if let Some(why) = rest.strip_prefix("action sleep ") {
        serial::write_line(&format!("[ ok ] acpi: {} (asking for sleep)", why));
        s.sleep = Some(String::from(why));
    } else if let Some(t) = rest.strip_prefix("action throttle ") {
        // Policy is acpid's; the kernel only bounds the level and applies it to applications.
        let (n, why) = t.split_once(' ').unwrap_or((t, ""));
        if let Ok(n) = n.parse::<u32>() {
            let l = proc::set_throttle(n);
            serial::write_line(&format!("[ ok ] acpi: thermal throttle {} of {} for applications ({})", l, proc::THROTTLE_STEPS, why));
        }
    } else if let Some(why) = rest.strip_prefix("action shutdown ") {
        serial::write_line(&format!("[fail] acpi: {} (shutting down)", why));
        s.shutdown = Some(String::from(why));
    } else if let Some(t) = rest.strip_prefix("action note ") {
        serial::write_line(&format!("[ ok ] acpi: {}", t));
    } else if let Some(p) = rest.strip_prefix("problem ") {
        serial::write_line(&format!("[warn] acpi: acpid: {}", p));
        if s.problems.len() < 16 { s.problems.push(String::from(p)); }
    } else if rest.starts_with("loaded ") {
        serial::write_line(&format!("[ ok ] acpi: acpid {}", rest));
    } else if s.pending.len() < MAX_LINES {
        s.pending.push(rest.chars().filter(|c| !c.is_control()).collect());
    }
}

fn stop(s: &mut Svc, why: &str) {
    if s.pid != 0 && proc::alive(s.pid) { let _ = proc::end(s.pid, 0, true); }
    serial::write_line(&format!("[warn] acpi: acpid {}", why));
    s.pid = 0;
    s.phase = Phase::Off;
    s.pending.clear();
    s.why = format!("acpid {}", why);
    s.down_at = now_ms().max(1);
}

/// Called from the main loop: takes `acpid`'s lines, ends it if it hangs, asks for a refresh when due, and
/// restarts it after a failure. Returns a reason when `acpid` asks for sleep.
pub fn poll(acpi: Option<&crate::drivers::acpi::Acpi>) -> Option<String> {
    let pid = SVC.lock().pid;
    if pid != 0 { for l in proc::take_lines(pid) { line(&l); } }
    let now = now_ms();
    let mut restart = false;
    {
        let mut s = SVC.lock();
        match s.phase {
            Phase::Waiting(_) if !proc::alive(s.pid) => stop(&mut s, "ended"),
            Phase::Waiting(since) if now.saturating_sub(since) > ipc::ANSWER_MS => stop(&mut s, "did not answer in time (AML stuck?); ended"),
            Phase::Idle(_) if !proc::alive(s.pid) => stop(&mut s, "ended"),
            Phase::Idle(at) if now.saturating_sub(at) >= ipc::REFRESH_MS => {
                if proc::kernel_send(s.pid, &[ipc::MSG_REFRESH]) { s.phase = Phase::Waiting(now); } else { stop(&mut s, "did not take a refresh"); }
            }
            // It was running and ended: start it again a refresh period later, a limited number of times.
            Phase::Off if s.down_at != 0 && s.restarts < MAX_RESTARTS && now.saturating_sub(s.down_at) >= ipc::REFRESH_MS => {
                s.restarts += 1;
                s.down_at = 0;
                restart = true;
            }
            _ => {}
        }
    }
    if restart {
        if let Some(a) = acpi.filter(|a| !a.aml.is_empty()) {
            match launch(&a.aml) {
                Ok(p) => { serial::write_line(&format!("[ ok ] acpi: acpid started again (pid {})", p)); let mut s = SVC.lock(); s.pid = p; s.phase = Phase::Waiting(now_ms()); }
                Err(e) => serial::write_line(&format!("[warn] acpi: acpid did not start again ({})", e)),
            }
        }
    }
    SVC.lock().sleep.take()
}

/// A critical temperature acpid reported, once.
pub fn take_shutdown() -> Option<String> { SVC.lock().shutdown.take() }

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
    v
}
