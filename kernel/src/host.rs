//! What a session asks of the machine it runs on (`aush::Host`): the kernel's answers.
use super::*;
use aurora_gfx::intl::layout::Chosen;

/// Recordings are written by the kernel task, not the initiating process.
/// Check before the initial empty file is made and again before publishing
/// the WAV: the task never owns a process's exclusive lock, and cannot
/// coordinate its delayed overwrite with a writable mapping.
pub(crate) fn recording_blocked(con: &Console, path: &str) -> Option<String> {
    if apppkg::system_integrity(path) {
        return Some(String::from("/System is sealed by System Integrity"));
    }
    if let Some(holder) = con.locks.write_blocked(path, 0) {
        return Some(format!("{} is locked by process {}", path, holder));
    }
    if con.s.fs.writable_mapping_lock_domain(path) {
        return Some(format!("{} has a writable mapping or pending writeback", path));
    }
    None
}

/// Moves captured sound into the recording under way, and when its time is up writes the WAV file as the
/// person who asked for it.
pub(crate) fn recording_pump(con: &mut Console) {
    let Some(rec) = con.s.host.rec.as_mut() else { return };
    let max = rec.secs as usize * 192_000;
    let live = con.s.host.hw.hda.as_mut().is_some_and(|h| h.capture_take(&mut rec.data));
    let done = !live || rec.data.len() >= max || arch::idt::TICKS.load(Ordering::Relaxed) >= rec.until;
    if !done { return; }
    if let Some(h) = con.s.host.hw.hda.as_mut() { h.capture_stop(); }
    let Some(mut rec) = con.s.host.rec.take() else { return };
    let Some(cred) = con.s.accounts.iter().find(|a| a.uid == rec.cred.uid)
        .map(|a| Cred { uid: a.uid, admin: a.admin && rec.cred.admin }) else {
        serial::write_line("[deny] audio: recording discarded, the recording account no longer exists");
        return;
    };
    let blocked = recording_blocked(con, &rec.path).or_else(|| {
        (con.s.label_of(&rec.path) > con.s.clearance(&cred)).then(|| String::from("above the recording account's clearance"))
    });
    if let Some(why) = blocked {
        // Do not remove or rewrite the destination on refusal: the lock's
        // holder or a mapped writer may have changed it since capture began.
        serial::write_line(&format!("[deny] audio: recording discarded, destination {} untouched: {}", rec.path, why));
        return;
    }
    rec.data.truncate(max);
    let n = rec.data.len() & !3;
    rec.data.truncate(n);
    let peak = rec.data.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs()).max().unwrap_or(0);
    let mut wav = Vec::with_capacity(44 + n);
    wav.extend_from_slice(&usnd::wav_header(n as u32));
    wav.extend_from_slice(&rec.data);
    match con.s.fs.write_file(&cred, &rec.path, &wav, false) {
        Ok(()) => serial::write_line(&format!("[ ok ] audio: recorded {} ms ({} bytes, peak {}) into {}{}", n as u64 * 1000 / 192_000, wav.len(), peak, rec.path,
            if live { "" } else { "; the capture stream stopped early" })),
        Err(e) => serial::write_line(&format!("[fail] audio: the recording could not be written to {}: {}", rec.path, e.as_str())),
    }
}

/// Kernel services exposed to Aura Shell.
pub(crate) struct Kernel { pub(crate) phys: u64, pub(crate) cpu: String, pub(crate) display: String, pub(crate) disk: String, pub(crate) hw: hw::Hw, pub(crate) drivers: udrv::Drivers, pub(crate) swap: Option<SwapPart>,
    /// Disks plugged in while the system runs that nobody has been told of yet.
    pub(crate) new_disks: Vec<aush::newdisk::NewDisk>,
    pub(crate) new_printers: Vec<crate::usbprn::Plugged>,
    /// Programs started from the session (`run`), for Ctrl+C in the Terminal.
    pub(crate) jobs: Vec<u32>,
    /// A microphone recording under way (`record`).
    pub(crate) rec: Option<Recording> }

/// A recording from the HD Audio capture input: who asked, where it goes, until when, and the sound so far.
pub(crate) struct Recording { cred: Cred, path: String, until: u64, secs: u32, data: Vec<u8> }
impl Recording { /** It ends now. */ pub(crate) fn cut(&mut self) { self.until = 0; } }

impl Host for Kernel {
    fn uptime_ms(&self) -> u64 { arch::idt::TICKS.load(Ordering::Relaxed) * 10 }
    fn epoch(&self) -> u64 { rtc::unix() }
    fn zone(&self) -> aurora_gfx::intl::zones::Zone { settings::zone().1 }
    fn clock_text(&self) -> String { rtc::local().iso() + " (" + &settings::zone_text() + ")" }
    fn mem(&self) -> MemInfo {
        let (u, t) = heap::stats();
        MemInfo { heap_used: u as u64, heap_total: t as u64, phys: self.phys }
    }
    fn sys(&self) -> Vec<(String, String)> {
        alloc::vec![
            ("Kernel".into(), String::from(VERSION) + " x86_64"),
            ("Firmware".into(), "UEFI (boot services exited)".into()),
            ("Processor".into(), self.cpu.clone()),
            ("Display".into(), format!("{}{}", self.display, crate::monitor::said(0))),
            ("Disk".into(), self.disk.clone()),
            ("Disk I/O".into(), { let (r, w, nr, nw) = telemetry::disk_totals(); format!("{} KiB read in {} requests, {} KiB written in {} requests since boot", r >> 10, nr, w >> 10, nw) }),
            ("Net I/O".into(), self.hw.nic.as_ref().map(|n| format!("{} packets received, {} sent", n.nic.rx_packets, n.nic.tx_packets)).unwrap_or_else(|| String::from("no network"))),
            ("Devices".into(), format!("{} PCI, {} USB, {}", self.hw.pci.len(), self.hw.usb_count(),
                self.hw.nic.as_ref().map(|n| if n.ip != [0; 4] { format!("eth0 {}", drivers::nic::ip_str(&n.ip)) } else { String::from("eth0 no lease") }).unwrap_or_else(|| String::from("no network")))),
        ]
    }
    fn boot_log(&self) -> Vec<String> { boot_log_timed() }
    fn reboot(&mut self) {
        if begin_shutdown(2) { return; }
        self.reboot_now();
    }
    fn trace(&mut self, line: &str) { if TEST_SERIAL { serial::write_line(line); } }
    fn sessions(&self) -> Vec<(u32, String, usize)> {
        let list = PARKED.lock().clone(); // a leaf lock: not held while `proc` takes SCHED
        list.into_iter().map(|(uid, name, _)| (uid, name, proc::of_uid(uid).len())).collect()
    }
    fn session_usage(&self, uid: u32) -> (u64, u64, u64) {
        let (_, pages, ms) = proc::uid_usage(uid);
        (pages as u64 * 4096, ms, proc::PARKED_SHARE_DIV)
    }
    fn end_session(&mut self, uid: u32) -> Result<usize, String> {
        if !PARKED.lock().iter().any(|p| p.0 == uid) { return Err(String::from("that person has no session in the background")); }
        let n = proc::end_uid(uid);
        PARKED.lock().retain(|p| p.0 != uid);
        sync_parked();
        END_SESSIONS.lock().push(uid);
        serial::write_line(&format!("session: ended uid {} ({} process(es))", uid, n));
        Ok(n)
    }
    fn usb4(&mut self, caller: &Cred, args: &[&str]) -> Vec<String> { self.hw.usb4(caller, args) }
    fn record(&mut self, caller: &Cred, path: &str, secs: u32) -> Result<String, String> {
        if self.rec.is_some() { return Err(String::from("a recording is already under way")); }
        let Some(h) = self.hw.hda.as_mut() else { return Err(String::from("no sound controller")) };
        let Some(input) = h.capture_input() else { return Err(String::from("the sound controller has no microphone or line input")) };
        // An idle controller may have been put in D3hot: bring it back (the driver sets it up again) first.
        if let Some(l) = runtime_pm::hda_wake(h) { serial::write_line(&l); }
        if !h.capture_start() { return Err(String::from("the sound driver did not start capturing")); }
        let until = arch::idt::TICKS.load(Ordering::Relaxed) + secs as u64 * 100;
        self.rec = Some(Recording { cred: *caller, path: String::from(path), until, secs, data: Vec::with_capacity(secs as usize * 192_000 + 4096) });
        serial::write_line(&format!("[ ok ] audio: recording {} s from the {} for uid {} (capture stream, ring-3 hda driver)", secs, input, caller.uid));
        Ok(format!("recording {} s from the {} into {}; the file is written when it ends", secs, input, path))
    }
    fn display_status(&mut self) -> Vec<String> {
        let (modes, wanted, applied, own, keep, (cur_w, cur_h)) = { let d = DISPLAY_MODES.lock(); (d.modes[..d.n].to_vec(), d.wanted, d.applied, d.own, d.keep, d.current) };
        let mut v = alloc::vec![format!("{}Display", aurora_gfx::provider::style::HEAD)];
        v.push(format!("  {}x{}, {}", cur_w, cur_h, self.display));
        v.push(match (wanted, applied) {
            (Some((w, h)), true) => format!("  set on the boot volume: {}x{} (applied)", w, h),
            (Some((w, h)), false) => format!("  set on the boot volume: {}x{}, which the firmware does not offer; kept its mode", w, h),
            (None, _) if own => String::from("  the mode that the screen says it is made for (no setting on the boot volume)"),
            (None, _) if keep => String::from("  mode chosen by the firmware, as set on the boot volume"),
            (None, _) => String::from("  mode chosen by the firmware (no setting on the boot volume)"),
        });
        let mut list = modes;
        list.sort_unstable_by_key(|m| (m.0 as u32 * m.1 as u32, m.0));
        let text: Vec<String> = list.iter().map(|(w, h)| format!("{}x{}", w, h)).collect();
        v.push(format!("  modes offered: {}", if text.is_empty() { String::from("none listed") } else { text.join(" ") }));
        for l in display_call(None).unwrap_or_default() { v.push(format!("  {}", l)); }
        use video::stats::{self as st, get};
        let kib = |c: &core::sync::atomic::AtomicU64| get(c) / 1024;
        let (frames, whole) = (get(&st::FRAMES), get(&st::WHOLE));
        v.push(format!("  presentation: {} frame(s), {} of them the whole screen ({} as the kernel's copy was new, {} magnified)",
            frames, whole, get(&st::FRESH), get(&st::ZOOMED)));
        v.push(format!("  copied: {} KiB from desktopd, {} KiB to the screen, {} KiB to the device (the whole screen every frame: {} KiB)",
            kib(&st::PULLED), kib(&st::PRESENTED), kib(&st::DEVICE), frames * (cur_w as u64 * cur_h as u64 * 4) / 1024));
        v.push(format!("  pictures: {} KiB copied once, from the decoder straight to desktopd", proc::COPIED.load(Ordering::Relaxed) / 1024));
        {
            use video::layer as ly;
            v.push(format!("  gpu layers: {}; {} window(s) on one while dragged or on their way, {} move(s) and {} paint(s) composed by the GPU, {} KiB of layer pixels",
                if ly::ok() { "composed by the display driver" } else { "off (the display driver does not compose them)" },
                get(&ly::LIFTS), get(&ly::MOVES), get(&ly::PAINTS), get(&ly::BYTES) / 1024));
        }
        for l in surface::status().lines() { v.push(format!("  {}", l)); }
        use video::pace;
        v.push(format!("  pacing: at most one frame every {} ms; {} frame(s), {} request(s) waited for the next refresh, {} waited longer than two, slowest frame {} ms",
            (get(&pace::PERIOD_US) + 500) / 1000, get(&pace::FRAMES), get(&pace::HELD), get(&pace::LATE), get(&pace::SLOWEST_US) / 1000));
        v.push(format!("  scheduling: desktopd ticked {} time(s), {} tick(s) not needed (nothing due)", get(&st::TICKS_SENT), get(&st::TICKS_SKIPPED)));
        v
    }
    fn display_modes(&self) -> Vec<(u16, u16)> { let d = DISPLAY_MODES.lock(); d.modes[..d.n].to_vec() }
    fn display_output(&mut self, n: u32, role: &str) -> Result<String, String> {
        display_call(Some((n, role))).map(|v| v.join("; "))
    }
    fn boot_volume(&self) -> Option<String> { self.drivers.media.clone() }
    fn print(&mut self, data: &[u8]) -> Result<String, String> {
        if data.is_empty() { return Err(String::from("the file is empty")); }
        let job = uchr::printable(data);
        let waiting = uchr::queue(udrv::LPT_BDF, &job)?;
        serial::write_line(&format!("[ ok ] printer: queued a job of {} bytes for LPT1 ({} bytes waiting)", job.len(), waiting));
        Ok(format!("{} bytes sent to the printer on LPT1 ({} waiting)", job.len(), waiting))
    }
    fn print_net_for(&mut self, uid: u32, uri: &str, job: &str, user: &str, format: &str, pin: &str, how: &str, doc: aush::Document) -> Result<u32, String> {
        let len = doc.len();
        let no = printport::post_job(uid, format!("{}\n{}\n{}\n{}\n{}\n{}", uri, job, user, format, pin, how), doc)?;
        serial::write_line(&format!("[ ok ] print: job {} ({} bytes, {}) handed to printd for {}", no, len, format, uri));
        Ok(no)
    }
    fn print_check(&mut self, uri: &str, pin: &str) -> Result<(), String> { printport::post(printport::ipc::POST_CHECK, format!("{}\n{}", uri, pin), aush::Document::Whole(Vec::new())).map(|_| ()) }
    fn print_find(&mut self) -> Result<(), String> { printport::post(printport::ipc::POST_FIND, String::new(), aush::Document::Whole(Vec::new())).map(|_| ()) }
    fn print_cancel(&mut self, job: u32) -> Result<(), String> { printport::post(printport::ipc::POST_CANCEL, format!("{}", job), aush::Document::Whole(Vec::new())).map(|_| ()) }
    fn print_queue(&mut self) -> Vec<String> { printport::status() }
    fn print_queue_for(&mut self, uid: u32, admin: bool) -> Vec<String> { printport::status_for(uid, admin) }
    fn printer_status(&mut self) -> Vec<String> {
        use proc::sysabi::chr::*;
        let Some(s) = uchr::status(udrv::LPT_BDF) else { return alloc::vec![String::from("no printer port (LPT1) on this machine")] };
        let st = s.status;
        let state = if st & LPT_PAPER_OUT != 0 { "out of paper" } else if st & LPT_ERROR_N == 0 { "error" } else if st & LPT_BUSY_N == 0 { "busy" }
                    else if st & LPT_SELECT != 0 { "ready" } else { "offline" };
        alloc::vec![
            format!("{}Printer", aurora_gfx::provider::style::HEAD),
            format!("  LPT1 at 0x378   {} (status {:#04x}), ring-3 lpt driver pid {}", state, st, s.pid),
            format!("  {} job(s), {} bytes printed, {} waiting, {} stall(s)", s.jobs, s.sent, s.waiting, s.errors),
        ]
    }
    fn serial(&mut self, args: &[&str]) -> Vec<String> {
        let b = udrv::COM2_BDF;
        let Some(s) = uchr::status(b) else { return alloc::vec![String::from("no second serial port (COM2) on this machine")] };
        match args {
            [] | ["status"] => alloc::vec![
                format!("{}Serial ports", aurora_gfx::provider::style::HEAD),
                String::from("  COM1 at 0x3f8   kernel log (115200 8N1)"),
                format!("  COM2 at 0x2f8   115200 8N1, ring-3 uart driver pid {}, line status {:#04x}, {} bytes sent, {} waiting, {} line error(s)", s.pid, s.status, s.sent, s.waiting, s.errors),
            ],
            ["send", rest @ ..] if !rest.is_empty() => {
                let mut text = rest.join(" ");
                text.push_str("\r\n");
                match uchr::queue(b, text.as_bytes()) {
                    Ok(_) => alloc::vec![format!("{}{} bytes sent on COM2", aurora_gfx::provider::style::OK, text.len())],
                    Err(e) => alloc::vec![format!("serial: {}", e)],
                }
            }
            ["read"] => {
                let got = uchr::read(b, 4096);
                if got.is_empty() { return alloc::vec![String::from("nothing received on COM2")]; }
                let mut v = alloc::vec![format!("{} bytes received on COM2:", got.len())];
                let text: String = got.iter().map(|&c| if c == b'\n' || (0x20..0x7F).contains(&c) { c as char } else { '.' }).collect();
                v.extend(text.lines().map(|l| format!("  {}", l)));
                v
            }
            ["test"] => match uchr::loopback_test() {
                Ok(m) => { serial::write_line(&format!("[ ok ] serial: COM2 {}", m)); alloc::vec![format!("{}COM2 {}", aurora_gfx::provider::style::OK, m)] }
                Err(e) => { serial::write_line(&format!("[fail] serial: COM2 {}", e)); alloc::vec![format!("serial: {}", e)] }
            },
            _ => alloc::vec![String::from("usage: serial [status | send <text> | read | test]")],
        }
    }
    fn hardware(&mut self, call: u8, args: &[&str]) -> Vec<String> {
        match call {
            aush::calls::DEVICES => match args {
                [] => self.hw.devices(),
                ["links"] => self.hw.links(),
                [slot] if slot.len() == 7 && slot.as_bytes()[2] == b':' && slot.as_bytes()[5] == b'.' => self.hw.describe(slot),
                _ => alloc::vec![String::from("usage: devices [links | <bus:dev.fn>]")],
            },
            aush::calls::DRIVES => {
                let mut v = alloc::vec![format!("{}Drives", aurora_gfx::provider::style::HEAD)];
                v.extend(self.hw.drives.iter().map(|d| format!("  {}", d)));
                for l in self.hw.usb_storage() { v.push(format!("  {}", l)); }
                v
            }
            aush::calls::USB => self.hw.usb(),
            aush::calls::NET => self.hw.net(args),
            aush::calls::CPU => self.hw.cpu(),
            aush::calls::IPC => match args {
                [] => {
                    let mut v = alloc::vec![format!("{}IPC (channels, pipes, local sockets)", aurora_gfx::provider::style::HEAD)];
                    v.extend(chan::report());
                    let t = chan::TRACE.load(core::sync::atomic::Ordering::Relaxed);
                    v.push(if t == 0 { String::from("  trace    off") } else { format!("  trace    process group {}", t) });
                    v
                }
                ["trace", "off"] => {
                    chan::TRACE.store(0, core::sync::atomic::Ordering::Relaxed);
                    alloc::vec![String::from("ipc: trace off")]
                }
                ["trace", pid] => match pid.parse::<u32>().ok().and_then(proc::group_of) {
                    Some(g) => {
                        chan::TRACE.store(g, core::sync::atomic::Ordering::Relaxed);
                        serial::write_line(&format!("ipc: tracing process group {} (pid {})", g, pid));
                        alloc::vec![format!("ipc: tracing the IPC of pid {} (group {}) to the log; `ipc trace off` stops", pid, g)]
                    }
                    None => alloc::vec![format!("ipc: no process {}", pid)],
                },
                _ => alloc::vec![String::from("usage: ipc [trace <pid>|off]")],
            },
            aush::calls::DRIVERS => {
                let mut v = alloc::vec![format!("{}User-mode drivers", aurora_gfx::provider::style::HEAD)];
                v.extend(self.drivers.report());
                v
            }
            _ => alloc::vec![String::from("unknown hardware call")],
        }
    }
    fn spawn(&mut self, name: &str, image: &[u8], uid: u32, user: &str, args: &[u8]) -> Result<u32, String> {
        let pid = start_image_as(name, image, uid, user, true)?;
        proc::set_args(pid, args);
        proc::release(pid);
        self.jobs.retain(|p| proc::alive(*p));
        if self.jobs.len() < 64 { self.jobs.push(pid); }
        Ok(pid)
    }
    fn tasks_io(&self, uid: u32, admin: bool) -> Vec<String> { proc::io_list(uid, admin) }
    fn tasks(&self) -> Vec<String> {
        let mut v = proc::list();
        v.push(format!("{}Rights (what the kernel lets each process do)", aurora_gfx::provider::style::HEAD));
        v.extend(proc::rights());
        v
    }
    fn services(&self) -> Vec<String> {
        let mut v = alloc::vec![];
        let (pid, n) = (SHELL_PID.load(Ordering::Relaxed), SHELL_RESTARTS.load(Ordering::Relaxed));
        let state = if SHELL_GAVE_UP.load(Ordering::Relaxed) { "stopped (restart limit reached)" } else if proc::alive(pid) { "running" } else { "not started" };
        v.push(format!("  aush            {:<8} pid {}, {} restart(s), at most {} per {} s", state, pid, n, SHELL_RESTART_LIMIT, SHELL_RESTART_WINDOW_MS / 1000));
        let (ipid, n) = (proc::init_pid(), INIT_RESTARTS.load(Ordering::Relaxed));
        let state = if INIT_GAVE_UP.load(Ordering::Relaxed) { "stopped (restart limit reached)" } else if ipid != 0 && proc::alive(ipid) { "running" } else { "not started" };
        v.push(format!("  initd           {:<8} pid {}, {} restart(s), at most {} per {} s", state, ipid, n, INIT_RESTART_LIMIT, INIT_RESTART_WINDOW_MS / 1000));
        for (pid, name) in proc::of_uid(proc::SERVICE_UID).into_iter().filter(|(p, _)| *p != ipid) {
            v.push(format!("    {:<13} running  pid {}, started by initd", name, pid));
        }
        // Port daemons run under their own accounts, still started and supervised by initd.
        if proc::init_managed() {
            let pp = pwrport::pid();
            if pp != 0 { v.push(format!("    {:<13} running  pid {}, started by initd (port daemon, uid {})", "powerd", pp, pwrport::POWER_UID)); }
            let np = drivers::stack::netd_pid();
            if np != 0 { v.push(format!("    {:<13} running  pid {}, started by initd (port daemon, uid {})", "netd", np, drivers::stack::NET_UID)); }
            let ap = acpisvc::acpid_pid();
            if ap != 0 { v.push(format!("    {:<13} running  pid {}, started by initd (port daemon, uid {})", "acpid", ap, acpisvc::ACPI_UID)); }
            let sp = soundport::pid();
            if sp != 0 { v.push(format!("    {:<13} running  pid {}, started by initd (port daemon, uid {}): {}", "soundd", sp, soundport::SOUND_UID, soundport::summary())); }
            let sp = speechport::pid();
            if sp != 0 { v.push(format!("    {:<13} running  pid {}, started by initd (port daemon, uid {})", "speechd", sp, speechport::SPEECH_UID)); }
            let pp = printport::pid();
            if pp != 0 { v.push(format!("    {:<13} running  pid {}, started by initd (port daemon, uid {})", "printd", pp, printport::PRINT_UID)); }
            let tp = timeport::pid();
            if tp != 0 { v.push(format!("    {:<13} running  pid {}, started by initd (port daemon, uid {})", "timed", tp, timeport::TIME_UID)); }
            let up = updateport::pid();
            if up != 0 { v.push(format!("    {:<13} running  pid {}, started by initd (port daemon, uid {})", "updaterd", up, updateport::UPDATE_UID)); }
        }
        let table = proc::service_report();
        if !table.is_empty() {
            v.push(format!("{}  Units (as initd reports them)", aurora_gfx::provider::style::DIM));
            v.extend(table.lines().map(|l| format!("    {}", l)));
        }
        v.push(format!("  display         running  {}", self.display));
        v.push(format!("  app permissions running  {} app call(s) denied since boot", APP_DENIALS.load(Ordering::Relaxed)));
        v.extend(self.drivers.report());
        v
    }
    fn service_control(&mut self, verb: &str, unit: &str) -> Result<String, String> {
        // Read-only: what initd last published about the unit.
        if verb == "status" {
            return proc::service_detail(unit).map(|v| v.join("\n")).ok_or_else(|| format!("initd has no unit named {}", unit));
        }
        let pid = proc::init_pid();
        if pid == 0 || !proc::alive(pid) { return Err(String::from("initd is not running")); }
        if SHUTDOWN.load(Ordering::Relaxed) != 0 { return Err(String::from("the system is shutting down")); }
        if verb == "reload" {
            INIT_RELOAD.store(true, Ordering::Relaxed);
            proc::end_init();
            svclog!("[ ok ] initd: reload requested by the admin; initd (pid {}) and its services stop, then start again", pid);
            return Ok(format!("reloading initd (pid {}) and every service", pid));
        }
        if unit.is_empty() || unit.len() > 32 || !unit.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            return Err(String::from("unit names are letters, digits, - and _"));
        }
        // From pid 0, which initd accepts as an administrator.
        if !proc::kernel_send(pid, format!("{} {}", verb, unit).as_bytes()) { return Err(String::from("initd is busy; try again")); }
        svclog!("[ ok ] initd: admin asked to {} {}", verb, unit);
        Ok(format!("asked initd to {} {}; see `services`", verb, unit))
    }
    fn end(&mut self, pid: u32, uid: u32, admin: bool) -> Result<String, String> { proc::end(pid, uid, admin) }
    fn power_off(&mut self) {
        if begin_shutdown(1) { return; }
        self.power_off_now();
    }
    fn sleep(&mut self, secs: u64) -> Result<String, String> {
        let ok = self.hw.acpi.as_ref().map_or(false, |a| a.slp_typ_s3.is_some() && a.facs != 0);
        if !ok { return Err(String::from("ACPI S3 is not available (no \\_S3 package or FACS)")); }
        power::request(secs);
        Ok(format!("synced; sleeping (ACPI S3) for {} s, the RTC alarm wakes the machine", secs))
    }
    fn power_check(&mut self) -> Result<String, String> {
        if power::phase() != power::Phase::Running { return Err(format!("the machine is {}", power::phase().name())); }
        power::request_check();
        Ok(String::from("checking the drivers' suspend and resume (no sleep); see `power status`"))
    }
    fn power_status(&self) -> Vec<String> { power::status(self.hw.acpi.as_ref()) }
    fn power_wakes(&self, uid: u32, admin: bool) -> Vec<String> { proc::wakes_report(uid, admin) }
    fn keyboard(&mut self, which: Option<&str>) -> Result<String, String> {
        match which {
            Some("next") => keyboard::next_layout(),
            Some(t) => {
                let c = Chosen::parse(t).ok_or_else(|| format!("no layouts {}", t))?;
                keyboard::choose_layouts(c);
                klog!("[ ok ] keyboard: layout {}", c.text());
                // configd stores it, for the sign-in screen after a restart.
                if let Some(cd) = proc::init_service("configd") { proc::kernel_send(cd, format!("set keyboard {}", c.text()).as_bytes()); }
            }
            None => {}
        }
        Ok(keyboard::chosen_layouts().text())
    }
    fn volume(&self) -> Option<(u8, bool)> { self.hw.hda.as_ref().and_then(|h| h.volume()) }
    fn set_volume(&mut self, percent: u8, muted: bool) { if let Some(h) = self.hw.hda.as_mut() { h.set_volume(percent, muted); } }
    fn key_repeat(&mut self, pace: u8) -> Result<(), String> { keyboard::set_repeat(pace); Ok(()) }
    fn locale(&mut self, tag: Option<&str>) -> Result<String, String> {
        if let Some(t) = tag {
            let l = aurora_gfx::intl::find(t).ok_or_else(|| format!("no locale {}", t))?;
            // Shown at once; configd stores it, and what it applies is what the system keeps.
            rtc::set_locale(&l);
            klog!("[ ok ] locale: {} ({})", l.tag, l.name);
            if let Some(cd) = proc::init_service("configd") { proc::kernel_send(cd, format!("set locale {}", l.tag).as_bytes()); }
        }
        Ok(String::from(rtc::locale().tag))
    }
    fn hostname(&self) -> String { hostname() }
    fn settings(&self) -> Vec<(String, String)> {
        let mut v = alloc::vec![(String::from("hostname"), hostname()), (String::from("locale"), String::from(rtc::locale().tag)), (String::from("timezone"), settings::zone().0),
            (String::from("discoverable"), String::from(if settings::discoverable() { "on" } else { "off" })),
            (String::from("network-time"), String::from(if settings::time_server().is_some() { "on" } else { "off" })), (String::from("time-server"), settings::time_server_name()),
            (String::from("update-server"), settings::update_server().unwrap_or_else(|| String::from("none"))), (String::from("auto-update"), String::from(settings::auto_update().name())), (String::from("file-check"), String::from(settings::file_check_name())), (String::from("program-memory"), settings::program_memory())];
        // Not settings: what set the clock last, what is wrong with the server, and what others find this computer by.
        if let Some(t) = timeport::set_text() { v.push((String::from("clock-set"), t)); }
        let trouble = timeport::trouble();
        if !trouble.is_empty() { v.push((String::from("clock-trouble"), trouble)); }
        if let Some(n) = self.hw.nic.as_ref().filter(|n| !n.found_as.is_empty()) { v.push((String::from("found-as"), n.found_as.clone())); }
        v
    }
    fn clock_status(&self) -> Vec<String> { timeport::status() }
    fn clock_set(&mut self, unix: u64, who: &str) -> Result<(), String> { timeport::set_by_hand(unix, who) }
    fn clock_sync(&mut self) -> Result<(), String> { timeport::ask() }
    fn update_server(&self) -> Option<String> { settings::update_server() }
    fn updates_ready(&mut self) -> Result<(), String> { updateport::ready() }
    fn updates_check(&mut self) -> Result<(), String> { updateport::check() }
    fn updates_status(&self) -> aush::updates::Doing { updateport::status() }
    fn auto_update(&self) -> apppkg::updates::Auto { settings::auto_update() }
    fn runs(&self, program: &str) -> bool { proc::runs(program) }
    fn boot_info(&self) -> Option<aurora_crypto::update::BootInfo> { crate::trial::info() }
    fn version(&self) -> &'static str { crate::VERSION.split(' ').nth(1).unwrap_or("") }
    fn config_set(&mut self, k: &str, v: &str) -> Result<String, String> {
        if !SETTINGS.contains(&k) { return Err(format!("no setting {}; `config` lists them", k)); }
        let Some(cd) = proc::init_service("configd") else { return Err(String::from("configd is not running, so the setting cannot be changed")) };
        if v.is_empty() || v.len() > settings::VALUE_MAX || v.bytes().any(|b| !b.is_ascii_graphic()) { return Err(String::from("not a value the system can use")); }
        if !proc::kernel_send(cd, format!("set {} {}", k, v).as_bytes()) { return Err(String::from("configd is busy; try again")); }
        Ok(format!("asked configd to set {} to {}", k, v))
    }
    fn power_inject(&mut self, a: &[&str]) -> Result<String, String> {
        if !TEST_SERIAL { return Err(String::from("power inject is only in test images")); }
        use pwrport::ipc::{self as w, Telemetry as T};
        let num = |i: usize| a.get(i).and_then(|v| v.parse::<i64>().ok());
        let idx = num(1).unwrap_or(0).clamp(0, 255) as u8;
        let c = |v: i64| (v * 1000) as i32;
        let t = match a.first().copied() {
            Some("clear") => { acpisvc::inject(None); return Ok(String::from("injected readings cleared")); }
            Some("thermal") => T::Thermal { temp_mc: c(num(2).ok_or("usage: power inject thermal <zone> <C> [passive C] [critical C]")?), passive_mc: num(3).map(c), critical_mc: num(4).map(c) },
            Some("battery") => T::Battery { percent: num(2).ok_or("usage: power inject battery <n> <percent> [charging]")?.clamp(0, 100) as u8,
                state: if a.get(3) == Some(&"charging") { w::BAT_CHARGING } else { w::BAT_DISCHARGING }, critical: false, health: None, minutes: None },
            Some("ac") => T::Ac { online: a.get(2) == Some(&"online") },
            Some("lid") => T::Lid { open: a.get(2) != Some(&"closed") },
            _ => return Err(String::from("usage: power inject thermal|battery|ac|lid <index> <value...> | clear")),
        };
        let b = t.encode();
        if T::decode(t.kind(), &b).is_none() { return Err(String::from("that reading is out of range")); }
        acpisvc::inject(Some((t.kind(), idx, 0, b)));
        Ok(format!("injected {:?} as device {} (flagged as injected; lasts 10 min or until `power inject clear`)", t, idx))
    }
    fn power_report(&self) -> Vec<String> { pwrport::report() }
    fn power_set(&mut self, key: &str, value: u64) -> Result<String, String> { pwrport::push_setting(key, value) }
    fn signing_key(&self) -> Option<[u8; 32]> { Some(*SIGNING_PUB) }
    fn measured_boot(&self) -> (String, Vec<String>) { (measure::status(), measure::log_lines()) }
    fn attest(&mut self, nonce: &[u8]) -> Result<Vec<String>, String> { measure::report(nonce) }
    fn revocation_changed(&mut self, signed: &[u8]) {
        match set_revocation(signed) { Ok(g) => klog!("[ ok ] revocation list generation {} in force", g), Err(e) => klog!("[warn] revocation list: {}", e) }
    }
    fn entropy_source(&self) -> String { String::from("CPU hardware RNG (RDSEED or RDRAND)") }
}

/// Moves the in-kernel HD Audio controller into an empty DMA domain, sends one verb (its CORB read and RIRB
/// write must be blocked and reported), then puts it back and checks the verb works again.
#[cfg(feature = "test-serial")]
pub(crate) fn iommu_selftest(con: &mut Console) {
    let say = |l: String| serial::write_line(&format!("kselftest: iommu: {}", l));
    let id = |v: Option<u32>| v.map_or(String::from("none"), |v| format!("{:#010x}", v));
    if !iommu::active() { say(String::from("no IOMMU")); return; }
    let Some(bdf) = udrv::snd_device() else { say(String::from("no HD Audio controller with a driver")); return };
    let Some(h) = con.s.host.hw.hda.as_mut() else { say(String::from("no HD Audio driver")); return };
    if let Some(l) = runtime_pm::hda_wake(h) { serial::write_line(&l); }
    // The ring-3 driver's controller already sits in its own DMA domain. The test asks the driver for the
    // codec id (the controller fetches the verb from memory and writes the answer to memory), then cuts the
    // device off from all memory, asks again, and gives the domain back.
    let before = h.codec_id();
    let _ = iommu::faults();
    if !iommu::hold(bdf, true) { say(String::from("the HD Audio controller has no DMA domain of its own")); return; }
    say(format!("{:02x}:{:02x}.{} cut off from memory (its domain is kept)", bdf.0, bdf.1, bdf.2));
    let _ = h.codec_id();
    let blocked = iommu::faults();
    for l in &blocked { say(l.clone()); }
    iommu::hold(bdf, false);
    // The verb the blocked controller could not fetch may still be pending: set the controller up again.
    let _ = h.resume();
    let after = h.codec_id();
    let _ = iommu::faults();
    say(format!("{} blocked access(es) while confined; codec id before {}, after {}: {}", blocked.len(), id(before), id(after),
        if !blocked.is_empty() && before.is_some() && before == after { "ok" } else { "BAD" }));
    // Every device: only a display controller may be open, and a device without a driver may not even master the bus.
    let pci = drivers::pci::scan();
    let all: Vec<_> = pci.iter().map(|d| (d.bus, d.dev, d.func)).collect();
    let Some((closed, confined, open)) = iommu::posture(&all) else { return };
    let odd = pci.iter().filter(|d| open.contains(&(d.bus, d.dev, d.func)) && d.class != 3).count();
    let masters = pci.iter().filter(|d| !drivers::pci::host_part(d.class, d.subclass) && !iommu::confines((d.bus, d.dev, d.func)) && d.read(0x04) & 4 != 0).count();
    say(format!("{} device(s) blocked, {} confined, {} open; {} open without a display, {} without a driver mastering the bus: {}",
        closed, confined, open.len(), odd, masters, if odd == 0 && masters == 0 && confined > 0 { "ok" } else { "BAD" }));
}

impl Kernel {
    pub(crate) fn power_off_now(&mut self) {
        serial::write_line("[ ok ] power off requested (ACPI S5)");
        if let Some(a) = &self.hw.acpi { a.power_off(); }
    }
    pub(crate) fn reboot_now(&mut self) -> ! {
        serial::write_line("[ ok ] restart requested");
        arch::cpu::restart()
    }
}

pub fn cpu_vendor() -> String {
    let r = core::arch::x86_64::__cpuid(0);
    let mut s = String::new();
    for w in [r.ebx, r.edx, r.ecx] { for b in w.to_le_bytes() { s.push(b as char); } }
    s
}
