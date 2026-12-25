//! The kernel log: lines go to COM1 and to the log the Terminal shows, `services.log` lines to logd as well. Also the
//! panic report and the desktop's trace.
use super::*;

/// A service manager line: kernel log, and the services log file.
macro_rules! svclog {
    ($($t:tt)*) => {{
        let line = alloc::format!($($t)*);
        klog!("{}", line);
        let stamped = alloc::format!("{} {}", rtc::read().with_offset(tz_offset_min()).iso(), line);
        let mut l = SVC_LOG.lock();
        // Bounded while nothing takes the lines (COM1 keeps everything).
        if l.len() >= 1024 { l.drain(..256); SVC_RELAYED.store(0, Ordering::Relaxed); }
        l.push(stamped);
    }};
}

/// Boot log shown in Terminal and mirrored to COM1. Bounded: once it holds LOG_MAX lines a quarter is dropped, the
/// oldest after those of the start (`logkeep`; COM1 keeps the full record).
pub(crate) static LOG: crate::klock::Mutex<Vec<String>> = crate::klock::Mutex::new(Vec::new());

pub(crate) const LOG_MAX: usize = 2048;

/// When each line of LOG was logged, in ms of kernel uptime (0 before the timer starts), kept beside it.
pub(crate) static LOG_AT: crate::klock::Mutex<Vec<u64>> = crate::klock::Mutex::new(Vec::new());

/// Lines dropped from LOG, after its first `logkeep::KEEP`.
pub(crate) static LOG_DROPPED: AtomicU64 = AtomicU64::new(0);

/// Uptime of the first frame (boot diagnostics measure up to it); 0 until then.
pub(crate) static FIRST_FRAME_MS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn log_push(line: String) {
    let ms = arch::idt::TICKS.load(Ordering::Relaxed) * 10;
    let mut l = LOG.lock();
    let mut at = LOG_AT.lock();
    // Both have a line for a line, so the same go.
    LOG_DROPPED.fetch_add(logkeep::trim(&mut l, LOG_MAX) as u64, Ordering::Relaxed);
    logkeep::trim(&mut at, LOG_MAX);
    l.push(line);
    at.push(ms);
}

/// Boot diagnostics, then the boot log with each line's uptime. Diagnostics (roadmap §14.2): the time to the first frame and
/// the longest steps before it, each the gap between a line and the one before it.
pub(crate) fn boot_log_timed() -> Vec<String> {
    let l = LOG.lock();
    let at = LOG_AT.lock();
    let mut v: Vec<String> = Vec::new();
    let first = FIRST_FRAME_MS.load(Ordering::Relaxed);
    if first != 0 {
        let mut steps: Vec<(u64, &String)> = at.windows(2).zip(l.iter().skip(1))
            .filter(|(w, _)| w[1] <= first).map(|(w, line)| (w[1] - w[0], line)).collect();
        steps.sort_by(|a, b| b.0.cmp(&a.0));
        v.push(format!("{}Boot: first frame after {} ms of kernel uptime; longest steps before it:", aurora_gfx::provider::style::HEAD, first));
        for (ms, line) in steps.into_iter().take(5).filter(|s| s.0 > 0) {
            let what: String = line.chars().take(90).collect();
            v.push(format!("  {:>6} ms  until {}", ms, what));
        }
    }
    v.extend(l.iter().zip(at.iter()).map(|(line, ms)| format!("[{:>5}.{:02}] {}", ms / 1000, ms % 1000 / 10, line)));
    let gone = LOG_DROPPED.load(Ordering::Relaxed);
    if gone > 0 { v.insert(v.len() - l.len() + logkeep::KEEP.min(l.len()), format!("  ({} lines left out here: the log was full)", gone)); }
    v
}

macro_rules! klog {
    ($($t:tt)*) => {{
        let line = alloc::format!($($t)*);
        crate::serial::write_line(&line);
        crate::log_push(line);
    }};
}

#[panic_handler]
pub(crate) fn panic(info: &core::panic::PanicInfo) -> ! {
    x86_64::instructions::interrupts::disable();
    serial::write_line("[fail] KERNEL PANIC");
    let mut s = heapless_fmt::Buf::new();
    let _ = core::fmt::write(&mut s, format_args!("{}", info));
    serial::write_line(s.as_str());
    // Context for the report: where it happened and what was running (no allocation, no waiting on locks).
    let cpu = smp::cpu();
    let mut c = heapless_fmt::Buf::new();
    let _ = core::fmt::write(&mut c, format_args!("panic context: cpu {} of {}, uptime {} ms, kernel image at {:#x}",
        cpu, smp::online(), arch::idt::TICKS.load(Ordering::Relaxed) * 10, KASLR[1].load(Ordering::Relaxed)));
    match proc::panic_context(cpu) {
        Some((pid, name)) => {
            let n = name.iter().position(|&b| b == 0).unwrap_or(name.len());
            let _ = core::fmt::write(&mut c, format_args!(", running pid {} ({})", pid, core::str::from_utf8(&name[..n]).unwrap_or("?")));
        }
        None => { let _ = core::fmt::write(&mut c, format_args!(", running task unknown (scheduler lock held or kernel idle)")); }
    }
    if let Some(n) = klock::held_here() { let _ = core::fmt::write(&mut c, format_args!(", {} spin lock(s) held", n)); }
    serial::write_line(c.as_str());
    smp::stop_others();
    serial::write_line("panic: every processor is stopped");
    loop { x86_64::instructions::hlt(); }
}

/// Allocation-free formatting for the panic path.
pub(crate) mod heapless_fmt {
    pub struct Buf { b: [u8; 512], n: usize }
    impl Buf {
        pub fn new() -> Self { Self { b: [0; 512], n: 0 } }
        pub fn as_str(&self) -> &str { core::str::from_utf8(&self.b[..self.n]).unwrap_or("?") }
    }
    impl core::fmt::Write for Buf {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            for &c in s.as_bytes() { if self.n < self.b.len() { self.b[self.n] = c; self.n += 1; } }
            Ok(())
        }
    }
}

/// The desktop's trace: logged on test images; the screen reader's announcements go to its voice on every image.
/// Announcements from one step (a command and the focus it leaves, say) are spoken together, in order; the next
/// step's cut them short, as a reader does when the focus moves on.
pub(crate) fn desk_trace(lines: Vec<String>) {
    // What is said, and what of it may be logged.
    let mut said: Vec<(String, String)> = Vec::new();
    for l in lines {
        let (l, own) = match l.split_once(aurora_gfx::a11y::UNLOGGED) { Some((l, own)) => (String::from(l), Some(String::from(own))), None => (l, None) };
        if let Some(t) = l.strip_prefix("reader: ") {
            // The same element again (typing: "Command line, text field, 3 characters" after "... 2 characters"):
            // only its latest state is said.
            let element = |x: &str| String::from(x.split(", ").next().unwrap_or(""));
            let logged = String::from(t);
            let t = own.unwrap_or_else(|| logged.clone());
            if said.last().is_some_and(|p| element(&p.0) == element(&t)) { said.pop(); }
            said.push((t, logged));
        }
        if TEST_SERIAL { serial::write_line(&l); }
    }
    if said.is_empty() { return; }
    let (all, logged): (Vec<String>, Vec<String>) = said.into_iter().unzip();
    speechport::say(&all.join(". "), &logged.join(". "));
}
