//! The kernel's side of the service tree: initd and the person's shell are started (and restarted) here, the
//! services log goes to logd, crash reports are written, and power off waits for the services to stop.
use super::*;

pub(crate) static SHELL_PID: AtomicU32 = AtomicU32::new(0);

pub(crate) static SHELL_RESTARTS: AtomicU32 = AtomicU32::new(0);

pub(crate) static SHELL_GAVE_UP: AtomicBool = AtomicBool::new(false);

/// A crash-looping shell is restarted at most this often, then left stopped.
pub(crate) const SHELL_RESTART_LIMIT: usize = 5;

pub(crate) const SHELL_RESTART_WINDOW_MS: u64 = 60_000;

pub(crate) static INIT_RESTARTS: AtomicU32 = AtomicU32::new(0);

pub(crate) static INIT_GAVE_UP: AtomicBool = AtomicBool::new(false);

/// The service manager is restarted (with its services) at most this often, then left stopped.
pub(crate) const INIT_RESTART_LIMIT: usize = 3;

pub(crate) const INIT_RESTART_WINDOW_MS: u64 = 60_000;

/// Set by `services reload`: the next end of initd is expected, not a failure.
pub(crate) static INIT_RELOAD: AtomicBool = AtomicBool::new(false);

/// Power off (1) or restart (2) waiting for initd to stop its units, and since when (ticks).
pub(crate) static SHUTDOWN: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

pub(crate) static SHUTDOWN_AT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// How long power off waits for the services to stop.
pub(crate) const SHUTDOWN_GRACE_MS: u64 = 5_000;

/// Lines for /var/log/services.log, each with the local time it was logged. logd owns the file where initd
/// runs: the main loop hands it these lines (`relay_service_log`), and writes the file itself only in images
/// without initd and, at power off, for the lines logd was no longer there to take.
pub(crate) static SVC_LOG: crate::klock::Mutex<Vec<String>> = crate::klock::Mutex::new(Vec::new());

/// How much of the first queued line logd already has (a line goes to it in several messages).
pub(crate) static SVC_RELAYED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

pub(crate) const SVC_LOG_PATH: &str = "/var/log/services.log";

pub(crate) const SVC_LOG_OLD: &str = "/var/log/services.log.1";

/// initd's logd. The service account has no person behind it; logd may use the services log (and nothing
/// else) with an administrator's rights, as initd may read its unit folder.
pub(crate) fn logd_caller(req: &proc::CallReq) -> bool { req.uid == proc::SERVICE_UID && proc::init_service("logd") == Some(req.pid) }

/// devd's display choices (`display <n> extend|left|mirror|dark`), kept across restarts.
pub(crate) const DEVD_DISPLAYS: &str = "/etc/aura/displays";

/// When the timed jobs that make up for missed runs last ran, for initd's next start.
pub(crate) const INITD_TIMERS: &str = "/etc/aura/timers";

/// The times up to which a person's own jobs have run, kept by their agentd in their home (`TIMERS` in agentd.rs).
pub(crate) const AGENTD_TIMERS: &str = ".aura-timers";

/// The system's settings, kept by configd across restarts.
pub(crate) const CONFIGD_SETTINGS: &str = "/etc/aura/settings";

/// The files initd and its services may use as their own, with an administrator's rights: initd the times of its
/// jobs, logd the services log, devd its display choices, configd the settings. Empty for any other caller.
pub(crate) fn own_files(req: &proc::CallReq) -> &'static [&'static str] {
    if req.uid != proc::SERVICE_UID { &[] }
    else if req.pid == proc::init_pid() { &[INITD_TIMERS] }
    else if logd_caller(req) { &[SVC_LOG_PATH, SVC_LOG_OLD] }
    else if proc::init_service("devd") == Some(req.pid) { &[DEVD_DISPLAYS] }
    else if proc::init_service("configd") == Some(req.pid) { &[CONFIGD_SETTINGS] }
    else { &[] }
}

/// The log is moved to services.log.1 beyond this size.
pub(crate) const SVC_LOG_MAX: u64 = 64 * 1024;

/// Asks initd to stop its units before power off (1) or restart (2). False if there is nothing to wait for.
pub(crate) fn begin_shutdown(kind: u8) -> bool {
    let pid = proc::init_pid();
    if pid == 0 || !proc::alive(pid) { return false; }
    if SHUTDOWN.compare_exchange(0, kind, Ordering::SeqCst, Ordering::SeqCst).is_err() { return true; }
    SHUTDOWN_AT.store(arch::idt::TICKS.load(Ordering::Relaxed), Ordering::SeqCst);
    if !proc::kernel_send(pid, b"shutdown") { svclog!("[warn] initd: could not deliver shutdown; waiting {} ms", SHUTDOWN_GRACE_MS); }
    svclog!("[ ok ] {}: asking initd (pid {}) to stop every service first", if kind == 1 { "power off" } else { "restart" }, pid);
    true
}

pub(crate) const CRASH_DIR: &str = "/var/log/crash";

/// Crash files kept (reports and core files); the oldest go first.
pub(crate) const CRASH_KEEP: usize = 24;

/// Whose a crash report is. It holds what the program had in memory, so a person's program leaves it to them alone, sealed
/// like their other private files; a system program's is for administrators.
fn crash_owner(uid: u32) -> u32 {
    if uid == aurafs::ADMIN_UID || uid >= chan::FIRST_USER_UID { uid } else { aurafs::SYSTEM_UID }
}

/// Writes the crash reports of processes stopped by a fault to /var/log/crash/NNNN-program-pid.txt (numbered in
/// order, the newest `CRASH_KEEP` kept) and notes each in the kernel log.
pub(crate) fn write_crash_reports(s: &mut Sess) {
    let reports = proc::take_crashes();
    if reports.is_empty() { return; }
    let (mut names, mut next) = crash_dir(s);
    let fs = &mut s.fs;
    let at = rtc::local().iso();
    for proc::Crash { name, pid, uid, report: mut text, plain, core } in reports {
        let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        let stem = format!("{:04}-{}-{}", next % 10000, safe, pid);
        let file = format!("{}.txt", stem);
        next += 1;
        let path = format!("{}/{}", CRASH_DIR, file);
        let mut owner = crash_owner(uid);
        // Someone who has signed out (a job of theirs went on): their key is gone, and nothing out of the program's memory
        // is written without it.
        let sealed = !fs.is_sealed(owner) || fs.is_unlocked(owner);
        if !sealed {
            text.truncate(plain);
            text.push_str("memory    left out: the account was signed out, so it could not be encrypted\n");
            owner = aurafs::SYSTEM_UID;
        }
        // The core file goes beside the report, for `gdb <program> <core>`; a report is still written without it.
        let core_note = if core.is_empty() || !sealed { String::new() } else {
            let cfile = format!("{}.core", stem);
            match fs.provision_file(&format!("{}/{}", CRASH_DIR, cfile), owner, aurafs::Sphere::Private, aurafs::NodeKind::File, &core) {
                Ok(()) => { names.push(cfile.clone()); format!("core      {}/{} ({} KiB, ELF: gdb <program> <core>)\n", CRASH_DIR, cfile, core.len() / 1024) }
                Err(e) => format!("core      not written ({:?})\n", e),
            }
        };
        let body = format!("{}{}written   {}\n", text, core_note, at);
        match fs.provision_file(&path, owner, aurafs::Sphere::Private, aurafs::NodeKind::File, body.as_bytes()) {
            Ok(()) => { klog!("[warn] crash: {} (pid {}) stopped by a fault; report in {}", name, pid, path); names.push(file); }
            Err(e) => klog!("[warn] crash: {} (pid {}) stopped by a fault; the report could not be written ({:?})", name, pid, e),
        }
        if TEST_SERIAL && !core_note.is_empty() { serial::write_line(&format!("crash| {}", core_note.trim_end())); }
        if TEST_SERIAL { for l in text.lines() { serial::write_line(&format!("crash| {}", l)); } }
    }
    crash_trim(s, names);
}

/// Once at the start: reports and core files of versions until 2026-12-25 could be read by every account. Whose program each was
/// is not known, so they become the administrators'.
pub(crate) fn close_old_crash_files(s: &mut Sess) {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::Relaxed) { return; }
    let (fs, k) = (&mut s.fs, &Cred::KERNEL);
    let mut n = 0;
    for l in fs.list(k, CRASH_DIR).unwrap_or_default() {
        if l.sphere != aurafs::Sphere::System || l.kind != aurafs::NodeKind::File || l.name.ends_with(KERNEL_REPORT) { continue; }
        let path = format!("{}/{}", CRASH_DIR, l.name);
        match fs.chown(k, &path, aurafs::SYSTEM_UID).and_then(|()| fs.set_sphere(k, &path, aurafs::Sphere::Private)) {
            Ok(()) => n += 1,
            Err(e) => klog!("[warn] crash: {} can still be read by every account ({:?})", path, e),
        }
    }
    if n > 0 { let _ = fs.sync(); klog!("[ ok ] crash: {} report(s) of earlier versions are now for administrators only", n); }
}
/// What the name of the kernel's own reports ends in (`stop.rs`): they hold nothing of a program's memory, and every account can
/// read them, like the kernel log.
const KERNEL_REPORT: &str = "-kernel.txt";

/// The files in `CRASH_DIR`, which is made if it is not there, and the next one's number.
fn crash_dir(s: &mut Sess) -> (Vec<String>, u32) {
    let (fs, k) = (&mut s.fs, &Cred::KERNEL);
    if fs.stat(k, "/var/log").is_err() { let _ = fs.provision_dir("/var/log", 0, aurafs::Sphere::System); }
    if fs.stat(k, CRASH_DIR).is_err() { let _ = fs.provision_dir(CRASH_DIR, 0, aurafs::Sphere::System); }
    let mut names: Vec<String> = fs.list(k, CRASH_DIR).map(|v| v.into_iter().map(|l| l.name).collect()).unwrap_or_default();
    names.sort();
    let next = names.last().and_then(|n| n.get(..4)).and_then(|n| n.parse::<u32>().ok()).map_or(1, |n| n + 1);
    (names, next)
}

/// The oldest files beyond `CRASH_KEEP` go.
fn crash_trim(s: &mut Sess, mut names: Vec<String>) {
    names.sort();
    while names.len() > CRASH_KEEP { let old = names.remove(0); let _ = s.fs.remove(&Cred::KERNEL, &format!("{}/{}", CRASH_DIR, old)); }
    let _ = s.fs.sync();
}

/// The report the kernel left when it had to stop (`stop.rs`), as NNNN-kernel.txt; its path.
pub(crate) fn write_kernel_report(s: &mut Sess, text: &str) -> Option<String> {
    let (mut names, next) = crash_dir(s);
    let file = format!("{:04}{}", next % 10000, KERNEL_REPORT);
    let path = format!("{}/{}", CRASH_DIR, file);
    let body = format!("{}written   {}\n", text, rtc::local().iso());
    let r = s.fs.provision_file(&path, 0, aurafs::Sphere::System, aurafs::NodeKind::File, body.as_bytes());
    match r {
        Ok(()) => klog!("[warn] stop: the report of the system's stop is in {}", path),
        Err(e) => { klog!("[warn] stop: the report of the system's stop could not be written ({:?})", e); return None; }
    }
    names.push(file);
    crash_trim(s, names);
    Some(path)
}

/// Hands queued service lines to logd, the owner of the services log. A line goes in messages of up to
/// `MSG_MAX` bytes: a `+` before each part that has more to follow, a `.` before the last. When logd's mailbox is
/// full the rest waits for the next pass, from where it stopped.
pub(crate) fn relay_service_log(logd: u32) {
    // logd's mailbox takes two messages at a time. After a burst (a reload logs some 300 lines) the file would lag
    // seconds behind at two a pass, so the kernel task follows logd, which reads on another CPU, for up to 2 ms.
    let until = video::pace::now_us() + 2_000;
    // A leaf lock: the lines are taken out, sent without it, and what logd had no room for goes back in front.
    let mut q = core::mem::take(&mut *SVC_LOG.lock());
    send_service_log(logd, &mut q);
    while !q.is_empty() && smp::online() > 1 && video::pace::now_us() < until {
        proc::flush_kick();
        for _ in 0..200 { core::hint::spin_loop(); }
        send_service_log(logd, &mut q);
    }
    if q.is_empty() { return; }
    let mut now = SVC_LOG.lock();
    q.append(&mut now);
    *now = q;
}

pub(crate) fn send_service_log(logd: u32, q: &mut Vec<String>) {
    let room = sysabi::MSG_MAX - 1;
    while let Some(line) = q.first() {
        // At most 4 parts (logd's mailbox): longer lines are cut there.
        let bytes = &line.as_bytes()[..line.len().min(room * sysabi::MSG_DEPTH)];
        let mut at = SVC_RELAYED.load(Ordering::Relaxed).min(bytes.len());
        loop {
            let end = (at + room).min(bytes.len());
            let mut m = [0u8; sysabi::MSG_MAX];
            m[0] = if end < bytes.len() { b'+' } else { b'.' };
            m[1..1 + end - at].copy_from_slice(&bytes[at..end]);
            // Two of logd's four mailbox slots stay for its clients (`log` from configd and the rest).
            if !proc::kernel_send_leaving(logd, &m[..1 + end - at], 2) { SVC_RELAYED.store(at, Ordering::Relaxed); return; }
            at = end;
            if at >= bytes.len() { break; }
        }
        q.remove(0);
        SVC_RELAYED.store(0, Ordering::Relaxed);
    }
}

/// Where initd runs, logd owns /var/log/services.log: queued lines go to it, and wait while it is not running
/// (starting, or restarting). With `last` (power off, after initd stopped logd) and in images without initd,
/// the kernel appends them itself, moving a full log to services.log.1.
pub(crate) fn flush_service_log(s: &mut Sess, last: bool) {
    if proc::init_managed() && !last {
        if let Some(ld) = proc::init_service("logd") { relay_service_log(ld); }
        return;
    }
    let fs = &mut s.fs;
    let lines = core::mem::take(&mut *SVC_LOG.lock());
    // A line logd had only part of is written whole here (logd keeps no part of a line).
    SVC_RELAYED.store(0, Ordering::Relaxed);
    if lines.is_empty() { return; }
    let k = &Cred::KERNEL;
    let mut text = String::new();
    for l in &lines { text.push_str(l); text.push('\n'); }
    match fs.stat(k, SVC_LOG_PATH) {
        Ok(st) if st.size > SVC_LOG_MAX => {
            let old = String::from(SVC_LOG_OLD);
            if fs.stat(k, &old).is_ok() { let _ = fs.remove(k, &old); }
            let _ = fs.rename(k, SVC_LOG_PATH, &old);
            let _ = fs.provision_file(SVC_LOG_PATH, 0, aurafs::Sphere::System, aurafs::NodeKind::File, text.as_bytes());
        }
        Ok(_) => { let _ = fs.write_file(k, SVC_LOG_PATH, text.as_bytes(), true); }
        Err(_) => { let _ = fs.provision_file(SVC_LOG_PATH, 0, aurafs::Sphere::System, aurafs::NodeKind::File, text.as_bytes()); }
    }
    let _ = fs.sync();
}

/// Starts initd, the service manager, under the system account. At boot it is the first process (pid 1).
pub(crate) fn start_init() -> Option<u32> {
    let Some((_, img)) = PROGRAMS.iter().find(|(n, _)| *n == "initd") else { klog!("[fail] initd: not in /bin"); return None };
    match verified("initd", img).and_then(|elf| proc::spawn("initd", elf, proc::SERVICE_UID, "system")) {
        Ok(pid) => {
            proc::set_init(pid);
            svclog!("[ ok ] initd: service manager started as pid {} (user system, uid {})", pid, proc::SERVICE_UID);
            Some(pid)
        }
        Err(e) => { svclog!("[fail] initd: {}", e); None }
    }
}

pub(crate) fn start_shell(con: &mut Console) -> Option<u32> {
    if con.s.me.uid == 65534 { return None; }
    let img = PROGRAMS[0].1;
    let (uid, name) = (con.s.me.uid, con.s.me.name.clone());
    match verified("aush", img).and_then(|elf| proc::spawn("aush", elf, uid, &name)) {
        Ok(pid) => { serial::write_line(&format!("proc: spawned aush pid {} uid {} (user-mode shell)", pid, uid)); con.shell = pid; SHELL_PID.store(pid, Ordering::Relaxed); Some(pid) }
        Err(e) => { serial::write_line(&format!("[fail] aush: {}", e)); None }
    }
}

/// Where initd reads unit files from disk, besides the units built into it.
pub const UNIT_DIR: &str = "/Library/LaunchDaemons";

/// Whether a call's path argument names the unit folder or a file directly in it (absolute, no `..`).
pub(crate) fn unit_path(args: &[&str]) -> bool { unit_path_in(args, UNIT_DIR) }

pub(crate) fn unit_path_in(args: &[&str], dir: &str) -> bool {
    let p = args.first().copied().unwrap_or("");
    p == dir || p.strip_prefix(dir).and_then(|r| r.strip_prefix('/')).is_some_and(|n| !n.is_empty() && !n.contains('/') && n != "." && n != "..")
}
