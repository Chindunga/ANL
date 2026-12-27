//! The speech port: the kernel's side of the speech daemon (`speechd`, see `abi/speechipc.rs`).
//!
//! The screen reader's announcements (the desktop's `reader:` lines) are passed to `speechd`, which turns them into sound and
//! plays it as a stream of its own (`soundport`). A new announcement cuts the one before short, as a reader does when the
//! focus moves on. initd starts `speechd`; without it the reader still writes its captions and log lines.
use crate::proc::{self, sysabi};
use crate::serial;
use alloc::format;
use alloc::string::String;
use core::sync::atomic::{AtomicU32, Ordering};

#[path = "../../abi/speechipc.rs"]
#[allow(dead_code)]
pub mod ipc;

pub const SPEECH_UID: u32 = 908;
/// The daemon's heap (8 MiB) and its stream of sound, with room to spare.
const MAP_LIMIT_PAGES: u64 = 4096;

/// The `speechd` that runs, for the main loop (0: none), and one that initd started and the main loop has not let go yet.
static PID: AtomicU32 = AtomicU32::new(0);
static PENDING: AtomicU32 = AtomicU32::new(0);

fn image() -> Option<&'static [u8]> { crate::PROGRAMS.iter().find(|(n, _)| *n == "speechd").map(|(_, i)| *i) }

fn prepare() -> Result<u32, String> {
    let image = image().ok_or_else(|| String::from("speechd is not installed"))?;
    let pid = proc::spawn_held("speechd", image, SPEECH_UID, "speech")?;
    proc::sandbox(pid, sysabi::ALLOW_CONSOLE | sysabi::ALLOW_MEMORY | sysabi::ALLOW_IPC, None);
    proc::set_map_limit(pid, MAP_LIMIT_PAGES);
    proc::mark_port(pid);
    Ok(pid)
}

/// initd starts `speechd` (its `speechd` unit): created held, under its own account and sandbox; the main loop
/// hands it its start message on the next pass. A running `speechd` is the one a restarted initd gets.
pub fn spawn_for_init() -> Result<u32, String> {
    let running = pid();
    if running != 0 && proc::alive(running) {
        serial::write_line(&format!("[ ok ] speech: initd took over the running speechd (pid {})", running));
        return Ok(running);
    }
    let pending = PENDING.load(Ordering::Relaxed);
    if pending != 0 && proc::alive(pending) { return Ok(pending); }
    let pid = prepare()?;
    PENDING.store(pid, Ordering::Relaxed);
    Ok(pid)
}

pub fn pid() -> u32 { PID.load(Ordering::Relaxed) }

/// Something for the reader to say, and what of it may be logged. Dropped when `speechd` is not running (the caption
/// still shows it).
pub fn say(text: &str, logged: &str) {
    let pid = pid();
    if pid == 0 { return; }
    for (i, part) in ipc::parts(text).enumerate() {
        let mut m = alloc::vec![if i == 0 { ipc::MSG_SAY } else { ipc::MSG_MORE }];
        m.extend_from_slice(part.as_bytes());
        if !proc::kernel_send(pid, &m) { if i == 0 { return; } else { break; } }
    }
    // Test images log what was passed on (the reader's lines are logged there too), for the voice check.
    if crate::TEST_SERIAL { serial::write_line(&format!("speech: say {}", logged)); }
}

/// One pass of the main loop: takes over a `speechd` initd started, and passes its log lines on.
pub fn poll() {
    let pending = PENDING.load(Ordering::Relaxed);
    if pending != 0 && pid() == 0 {
        PENDING.store(0, Ordering::Relaxed);
        if proc::kernel_send(pending, &[ipc::MSG_START, crate::TEST_SERIAL as u8]) {
            PID.store(pending, Ordering::Relaxed);
            serial::write_line(&format!("[ ok ] speech: speechd (pid {}, uid {}, console/memory/messages only) started by initd; the screen reader speaks", pending, SPEECH_UID));
        } else {
            serial::write_line("[warn] speech: speechd did not start; the screen reader shows captions only");
            if proc::alive(pending) { let _ = proc::end(pending, 0, true); }
        }
    }
    let pid = pid();
    if pid == 0 { return; }
    for l in proc::take_lines(pid) { serial::write_line(&l); }
    if !proc::alive(pid) {
        serial::write_line(&format!("[warn] speech: speechd (pid {}) ended; initd decides whether it starts again", pid));
        PID.store(0, Ordering::Relaxed);
    }
}
