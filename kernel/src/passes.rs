//! One pass of the kernel task over the services, phase by phase (`evloop` calls them in order). None of this
//! knows the desktop: what a person should see goes into the [`Outbox`], which `desk` empties after each phase.
use super::*;

/// Whether this image runs initd.
pub(crate) const INIT_ON: bool = !NATIVE_PROBE && !PERFORMANCE_LIVE;

/// Something a service pass has for the screen.
pub(crate) enum Word {
    /// Lines for the Terminal of the person at the screen.
    Print(Vec<String>),
    /// Lines programs wrote, each with its account: they go to that person's desktop.
    Output(Vec<(u32, String)>),
    /// Draw the whole screen again (a volume came, the clock changed).
    Repaint,
    /// Ask for the PIN, and why.
    Lock(&'static str),
}
#[derive(Default)]
pub(crate) struct Outbox(pub(crate) Vec<Word>);
impl Outbox {
    fn print(&mut self, lines: Vec<String>) { self.0.push(Word::Print(lines)); }
    fn output(&mut self, lines: Vec<(u32, String)>) { self.0.push(Word::Output(lines)); }
    pub(crate) fn repaint(&mut self) { self.0.push(Word::Repaint); }
    fn lock(&mut self, why: &'static str) { self.0.push(Word::Lock(why)); }
}

/// PCI Express slots that take drives while running, and when they and the backups are looked at next (ticks).
pub(crate) struct Watch { slots: Vec<hotplug::Slot>, hotplug_at: u64, backup_at: u64, round_at: u64, unasked_at: u64 }
impl Watch {
    pub(crate) fn new(con: &Console) -> Watch {
        let slots = hotplug::slots(&con.s.host.hw.pci);
        for sl in &slots { klog!("[ ok ] hotplug: PCIe slot {} (bus {:02x}) watched for drives{}", sl.name(), sl.sec, if sl.present() { ", occupied at boot" } else { "" }); }
        Watch { slots, hotplug_at: 0, backup_at: 0, round_at: 0, unasked_at: 0 }
    }
}

/// Matches USB devices, the BMC's virtual ones and disks in bays that appeared while devd runs: it chooses their driver
/// (checked against the class here). True if something was mounted or went away.
pub(crate) fn devices(con: &mut Console, devd: Option<u32>, now_ms: u64) -> bool {
    for x in con.s.host.hw.usb.iter_mut() { for l in x.matching(devd, now_ms) { klog!("{}", l); } }
    if let Some(b) = con.s.host.hw.bmc.as_mut() { b.sync(devd, now_ms, &mut |l| klog!("{}", l)); }
    let changed = sync_bays(&mut con.s, rtc::unix(), devd, now_ms);
    if let Some(l) = trial::history(&mut con.s.fs, FIRST_FRAME_MS.load(Ordering::Relaxed)) { klog!("{}", l); }
    if trial::pending() {
        if let Some(l) = trial::check(&mut con.s.fs, now_ms, FIRST_FRAME_MS.load(Ordering::Relaxed)) { klog!("{}", l); }
    }
    changed
}

/// The adapter's driver is ready: the network state, with the firewall rules, static address and Wi-Fi networks kept
/// from earlier starts.
fn network_up(con: &mut Console) {
    let Some(mac) = udrv::nic_ready() else { return };
    let nic = drivers::nic::UserNic::new(mac);
    serial::write_line(&format!("[ ok ] {}: user-mode driver ready, per-boot local MAC, link {}", udrv::nic_name().0, if nic.link_up() { "up" } else { "down" }));
    serial::write_line("[ ok ] net: smoltcp 0.12 TCP/IP stack on eth0 (ARP, IPv4, DHCP, ICMP, UDP, DNS, TCP), run by the netd service");
    let mut net = drivers::stack::Net::new(nic);
    // Rules kept from earlier starts.
    let admin = Cred { uid: 0, admin: true };
    if let Ok(text) = con.s.fs.read_file(&admin, drivers::stack::FW_FILE) {
        let n = net.firewall.load_text(&String::from_utf8_lossy(&text));
        serial::write_line(&format!("[ ok ] firewall: {} rule(s) loaded from {}", n, drivers::stack::FW_FILE));
    }
    // The admin's static address, kept from earlier starts.
    if let Some(cfg) = con.s.fs.read_file(&admin, drivers::stack::NET_FILE).ok().and_then(|t| drivers::stack::StaticV4::load(&String::from_utf8_lossy(&t))) {
        // No netd yet (initd starts it): kept, and applied when it is taken over.
        if net.service().is_none() {
            net.static_v4 = Some(cfg);
            serial::write_line(&format!("[ ok ] net: eth0 {} (from {}; applied when netd starts)", cfg.text(), drivers::stack::NET_FILE));
        } else { match net.ifconfig(Some(cfg)) {
            Ok(_) => serial::write_line(&format!("[ ok ] net: eth0 {} (from {})", cfg.text(), drivers::stack::NET_FILE)),
            Err(e) => serial::write_line(&format!("[warn] net: the static address in {} was not applied: {}", drivers::stack::NET_FILE, e)),
        } }
        net.net_dirty = false;
    }
    // Remembered Wi-Fi networks: told to netd now if it was here before the adapter, else when it is taken over.
    if let Ok(text) = con.s.fs.read_file(&Cred::KERNEL, drivers::stack::WIFI_FILE) {
        let n = net.wifi_load(&String::from_utf8_lossy(&text));
        serial::write_line(&format!("[ ok ] wifi: {} remembered network(s) loaded from {}", n, drivers::stack::WIFI_FILE));
        if n > 0 && net.service().is_some() {
            if let Err(e) = net.wifi_tell() { serial::write_line(&format!("[warn] net: the remembered Wi-Fi networks did not reach netd: {}", e)); }
        }
    }
    // The VPN that comes up at every start: netd has it before it has an address, so nothing goes past the tunnel.
    if let Ok(text) = con.s.fs.read_file(&Cred::KERNEL, drivers::stack::VPN_FILE) {
        if net.vpn_load(text) { serial::write_line(&format!("[ ok ] net: the VPN from {} comes up with netd", drivers::stack::VPN_FILE)); }
    }
    net.set_name(settings::network_name());
    con.s.host.hw.nic = Some(net);
}

/// Moves frames, serves the web page's files, and saves the network settings that changed.
pub(crate) fn network(con: &mut Console) {
    if con.s.host.hw.nic.is_none() { network_up(con); }
    if let Some(n) = con.s.host.hw.nic.as_mut() {
        if settings::NAME_CHANGED.swap(false, Ordering::AcqRel) { n.set_name(settings::network_name()); }
        n.poll();
        let fs = &mut con.s.fs.root;
        n.serve_step(&mut |path| http_public(fs, path));
        n.poll();
        for l in n.events.drain(..) {
            let tag = if l.starts_with("net: the network service") || l.starts_with("netd:") || l.starts_with("panic") { "[warn]" } else { "[ ok ]" };
            serial::write_line(&format!("{} {}", tag, l));
        }
        for l in n.firewall.log.drain(..) { svclog!("[deny] {}", l); }
        if core::mem::take(&mut n.firewall.dirty) {
            let text = n.firewall.save_text();
            let admin = Cred { uid: 0, admin: true };
            let ok = con.s.fs.write_file(&admin, drivers::stack::FW_FILE, text.as_bytes(), false).is_ok() && con.s.fs.sync_all().is_ok();
            serial::write_line(&format!("{} firewall: {} rule(s) saved to {}", if ok { "[ ok ]" } else { "[warn]" }, n.firewall.rules.len(), drivers::stack::FW_FILE));
        }
        if core::mem::take(&mut n.net_dirty) {
            let text = n.static_v4.map_or(String::from("dhcp\n"), |s| s.text() + "\n");
            let admin = Cred { uid: 0, admin: true };
            let ok = con.s.fs.write_file(&admin, drivers::stack::NET_FILE, text.as_bytes(), false).is_ok() && con.s.fs.sync_all().is_ok();
            serial::write_line(&format!("{} net: eth0 configuration saved to {} ({})", if ok { "[ ok ]" } else { "[warn]" }, drivers::stack::NET_FILE, text.trim()));
        }
        if core::mem::take(&mut n.wifi_dirty) {
            let text = n.wifi_save();
            let fs = &mut con.s.fs;
            // A system file only the kernel reads: made as one the first time.
            let ok = if fs.stat(&Cred::KERNEL, drivers::stack::WIFI_FILE).is_ok() { fs.write_file(&Cred::KERNEL, drivers::stack::WIFI_FILE, text.as_bytes(), false).is_ok() }
                     else { fs.provision_file(drivers::stack::WIFI_FILE, aurafs::SYSTEM_UID, aurafs::Sphere::Private, aurafs::NodeKind::File, text.as_bytes()).is_ok() };
            let ok = ok && fs.sync_all().is_ok();
            serial::write_line(&format!("{} wifi: {} remembered network(s) saved to {}", if ok { "[ ok ]" } else { "[warn]" }, n.wifi_known.len(), drivers::stack::WIFI_FILE));
        }
        if core::mem::take(&mut n.vpn_dirty) {
            let (auto, fs) = (n.vpn_auto, &mut con.s.fs);
            if let Some(text) = n.vpn_save() {
                // Made the first time, like the Wi-Fi file; with nothing to keep, emptied (never made for that).
                let there = fs.stat(&Cred::KERNEL, drivers::stack::VPN_FILE).is_ok();
                let ok = if there { fs.write_file(&Cred::KERNEL, drivers::stack::VPN_FILE, text, false).is_ok() }
                         else { !auto || fs.provision_file(drivers::stack::VPN_FILE, aurafs::SYSTEM_UID, aurafs::Sphere::Private, aurafs::NodeKind::File, text).is_ok() };
                let ok = ok && fs.sync_all().is_ok();
                serial::write_line(&format!("{} net: the VPN {} at every start", if ok { "[ ok ]" } else { "[warn] not saved:" }, if auto { "comes up" } else { "no longer comes up" }));
            }
        }
        if let Some(sv) = n.serve.as_mut() { for l in sv.log.drain(..) { serial::write_line(&l); } }
    }
    timeport::poll(&mut con.s);
    updateport::poll(&mut con.s);
}

/// Starts the person's shell again if it ended (with a limit).
pub(crate) fn shell(con: &mut Console, out: &mut Outbox) {
    // User-mode shell: hand it typed lines and serve its calls.
    if con.shell != u32::MAX && !proc::alive(con.shell) {
        agents::shell_changed(con.shell, u32::MAX);
        con.shell = u32::MAX;
        let now_ms = arch::idt::TICKS.load(Ordering::Relaxed) * 10;
        if con.shell_restarts.allow(now_ms) {
            SHELL_RESTARTS.fetch_add(1, Ordering::Relaxed);
            if let Some(pid) = start_shell(con) {
                agents::shell_changed(u32::MAX, pid);
                out.print(alloc::vec![format!("{}Aura Shell restarted", aurora_gfx::provider::style::DIM)]);
            }
        } else if !SHELL_GAVE_UP.swap(true, Ordering::Relaxed) {
            serial::write_line("[fail] aush: restart limit reached, shell left stopped until the next sign-in");
            out.print(alloc::vec![format!("{}Aura Shell stopped: it failed {} times in a minute", aurora_gfx::provider::style::ERR, SHELL_RESTART_LIMIT)]);
        }
    }
}

/// Starts initd again if it ended: its services go with it (with a limit; expected on `services reload` and power off).
pub(crate) fn init(con: &mut Console) {
    let ipid = proc::init_pid();
    let shutting = SHUTDOWN.load(Ordering::SeqCst);
    if INIT_ON && ipid != 0 && !proc::alive(ipid) {
        proc::set_init(0);
        proc::clear_service_report();
        let n = proc::end_uid(proc::SERVICE_UID);
        let now_ms = arch::idt::TICKS.load(Ordering::Relaxed) * 10;
        if shutting != 0 {
            svclog!("[ ok ] initd (pid {}) stopped every service and exited", ipid);
        } else if INIT_RELOAD.swap(false, Ordering::Relaxed) {
            svclog!("[ ok ] initd (pid {}) stopped for reload; ended its {} service process(es)", ipid, n);
            INIT_GAVE_UP.store(false, Ordering::Relaxed);
            start_init();
        } else {
            svclog!("[fail] initd (pid {}) ended; ended its {} service process(es)", ipid, n);
            if con.init_restarts.allow(now_ms) {
                INIT_RESTARTS.fetch_add(1, Ordering::Relaxed);
                start_init();
            } else if !INIT_GAVE_UP.swap(true, Ordering::Relaxed) {
                svclog!("[fail] initd: restart limit reached ({} in {} s), services left stopped", INIT_RESTART_LIMIT, INIT_RESTART_WINDOW_MS / 1000);
            }
        }
    }
}

/// What the hardware reports by itself: blocked DMA, idle sound, ACPI events, an emergency power-off.
pub(crate) fn hardware_events(con: &mut Console) {
    for l in iommu::faults() { svclog!("[deny] {}", l); }
    {
        let busy = con.player.is_some() || con.s.host.rec.is_some() || con.s.host.hw.hda.as_ref().is_some_and(|h| h.running());
        if let Some(l) = runtime_pm::hda_tick(busy) { serial::write_line(&l); }
        // No protocol-3 powerd decides device power states: the kernel's built-in rules.
        if runtime_pm::fallback_due(pwrport::deciding_devices()) {
            serial::write_line("[warn] pm: no powerd decides device power states: the kernel's fallback rules apply");
            for l in runtime_pm::suspend_unclaimed(&mut con.s.host.hw.pci) { serial::write_line(&l); }
        }
    }
    // ACPI events (polled; see acpi_events).
    let named = acpisvc::take_power_button().then_some(acpi_events::Event::PowerButton);
    for ev in acpi_events::poll().into_iter().chain(named) {
        let l = match ev {
            acpi_events::Event::PowerButton => {
                let l = String::from("acpi: power button pressed; shutting down in order");
                svclog!("[ ok ] {}", l);
                Host::power_off(&mut con.s.host);
                l
            }
            acpi_events::Event::SleepButton => { acpisvc::sleep_button(); let l = String::from("acpi: sleep button pressed; powerd decides"); svclog!("[ ok ] {}", l); l }
            acpi_events::Event::Gpe(n) => {
                // Lids, batteries and thermal zones usually signal through a GPE. acpid runs the firmware's method
                // for it; without one, it reads the devices again now.
                if acpisvc::event(n) { continue; }
                let l = format!("acpi: GPE {} fired; no AML handler for it, so it is now disabled; acpid reads the devices again", n);
                svclog!("[info] {}", l); l
            }
        };
        acpi_events::note(format!("{} ms: {}", arch::idt::TICKS.load(Ordering::Relaxed) * 10, l));
    }
    // An emergency power-off: powerd's request, the fallback policy's (no powerd), or the kernel's safety
    // net when a critical temperature was not acted on in time. Recorded for the next boot first.
    if let Some(why) = pwrprov::take_emergency() {
        svclog!("[fail] power: emergency: {}; shutting down in order", why);
        let rec = format!("{} {}\n", rtc::now().iso(), why);
        let _ = con.s.fs.root.log(pwrprov::EMERGENCY_LOG, rec.as_bytes());
        let _ = con.s.fs.sync();
        Host::power_off(&mut con.s.host);
    }
}

/// Power off or restart once initd has stopped its units (or the grace time is over).
pub(crate) fn shutdown(con: &mut Console) {
    let shutting = SHUTDOWN.load(Ordering::SeqCst);
    if shutting == 0 { return; }
    let waited = (arch::idt::TICKS.load(Ordering::Relaxed) - SHUTDOWN_AT.load(Ordering::SeqCst)) * 10;
    let pid = proc::init_pid();
    if pid == 0 || !proc::alive(pid) || waited >= SHUTDOWN_GRACE_MS {
        if waited >= SHUTDOWN_GRACE_MS && pid != 0 { svclog!("[warn] initd did not stop within {} ms; going ahead", SHUTDOWN_GRACE_MS); }
        // initd's last lines, then the log file, then the disks.
        for (_, uid, l) in proc::collect() { if uid == proc::SERVICE_UID { svclog!("{}", l.chars().filter(|c| *c as u32 >= 0x20).collect::<String>()); } }
        flush_service_log(&mut con.s, true);
        con.s.round_pause();
        if !memserve::flush_writebacks(&mut con.s, &con.locks) { serial::write_line("[warn] shutdown: mapped file writebacks remain unsynced"); }
        if let Err(e) = con.s.fs.sync_all() { serial::write_line(&format!("[warn] shutdown: storage sync failed: {}", e.as_str())); }
        if shutting == 1 { con.s.host.power_off_now(); } else { con.s.host.reboot_now(); }
    }
}

/// Held calls and prompts, disks being encrypted, cards arriving in slots, and backups that are due.
pub(crate) fn storage(con: &mut Console, w: &mut Watch, out: &mut Outbox) {
    con.prompt_housekeeping(arch::idt::TICKS.load(Ordering::Relaxed) * 10);
    con.files_housekeeping(arch::idt::TICKS.load(Ordering::Relaxed) * 10);
    // Key rotations of encrypted disks, a few hundred blocks a pass.
    con.s.fs.maintain();
    con.jobs_step();
    let t = arch::idt::TICKS.load(Ordering::Relaxed);
    if !w.slots.is_empty() && t >= w.hotplug_at {
        w.hotplug_at = t + 25;
        if storage_hotplug(&mut con.s, &mut w.slots) { con.s.mounts_changed(); out.repaint(); }
    }
    // Scheduled backups: checked every ten seconds, begun when due and the disk is there.
    if t >= w.backup_at {
        w.backup_at = t + 1000;
        let locks = &con.locks;
        if let Some(l) = con.s.backup_tick_checked(&mut |p| locks.write_blocked(p, 0).map(|h| format!("{} is locked by process {}", p, h))) {
            klog!("[ ok ] backup: {}", l);
        }
    }
}

/// How long nobody has used the machine when it begins to do what it does by itself.
const IDLE_MS: u64 = if TEST_SERIAL { 3_000 } else { 120_000 };
/// All files of the system disk are read now and then (`config set file-check`), for damage that nobody would notice: only
/// while nobody is at the machine, nothing long is being done and it is not on its battery, and a tenth of the time at most.
pub(crate) fn rounds(con: &mut Console, last_input: u64, w: &mut Watch) {
    let t = arch::idt::TICKS.load(Ordering::Relaxed);
    if t < w.round_at { return; }
    w.round_at = t + 100;
    let due = con.s.round_due(settings::file_check().into());
    if !due || !unused(con, last_input) { return; }
    if acpisvc::on_battery() { return; }
    if let Some(e) = con.s.round_step() { rootfs::read_through(&e); }
    let now = arch::idt::TICKS.load(Ordering::Relaxed);
    w.round_at = now + ((now - t) * 9).max(2);
}

/// Whether nobody is at the machine and nothing long is being done.
fn unused(con: &Console, last_input: u64) -> bool {
    arch::idt::TICKS.load(Ordering::Relaxed) * 10 >= last_input + IDLE_MS && con.s.jobs_running() == 0 && !con.player.as_ref().is_some_and(|p| p.playing) && SHUTDOWN.load(Ordering::SeqCst) == 0
}

/// What the update server brought is installed while nobody uses the machine, if an administrator chose so.
pub(crate) fn unasked(con: &mut Console, last_input: u64, w: &mut Watch) {
    let now = arch::idt::TICKS.load(Ordering::Relaxed) * 10;
    if now < w.unasked_at { return; }
    w.unasked_at = now + 1_000;
    if unused(con, last_input) { w.unasked_at = now + updateport::install_unasked(&mut con.s); }
}

/// Sleep and wake: asks powerd, passes on acpid's readings, and puts the machine to sleep when a plan is ready.
/// `last_input` is when the person last did something.
pub(crate) fn power(con: &mut Console, fb: &video::Framebuffer, last_input: u64, out: &mut Outbox) {
    // Sleep requests go to powerd; it answers with a plan once its clients are ready (or the deadline passed).
    let mut plan = power::due(&mut con.s).and_then(pwrport::request);
    // acpid only reports. Its telemetry goes to powerd (the policy authority); while no protocol-2 powerd
    // runs, the kernel's fallback policy acts on it and may ask for sleep (lid closed, battery critical).
    acpisvc::poll(con.s.host.hw.acpi.as_ref());
    if let Some(why) = pwrport::telemetry_pass() {
        if plan.is_none() { plan = pwrport::request(power::Plan { secs: LID_SLEEP_SECS, why }); }
    }
    if plan.is_none() { plan = pwrport::poll(&mut con.s, last_input); }
    for (warn, text) in pwrport::take_notes() {
        svclog!("[{}] power: {}", if warn { "warn" } else { " ok " }, text);
        out.print(alloc::vec![format!("power: {}", text)]);
        out.repaint();
    }
    if let Some(lines) = power::check_due() {
        let keep: Vec<String> = lines.into_iter().filter(|l| !l.starts_with("[ ok ] power: ") || l.contains("drivers ") || l.contains("check done")).collect();
        out.print(keep);
    }
    if let Some(pw) = plan {
        let (lines, slept) = power::sleep_now(&mut con.s, &con.locks, pw, fb);
        out.print(lines);
        if slept { trial::reset_health(); out.lock("wake"); }
        pwrport::resumed(slept);
        acpisvc::resumed();
        con.resource = telemetry::Recorder::default();
        // The sound card was reset while asleep: a clip starts over from the beginning.
        if let Some(pb) = con.player.as_mut() { pb.stop(None); pb.ended = true; }
        out.repaint();
    }
}

/// Programs that ended and lines they wrote: crash reports, the kernel log, the services log, and what is for a person.
pub(crate) fn exits(con: &mut Console, out: &mut Outbox) {
    con.s.host.drivers.watch(&mut |l| klog!("{}", l));
    let lines = proc::collect();
    write_crash_reports(&mut con.s);
    // The root volume is there once the first frame is.
    if FIRST_FRAME_MS.load(Ordering::Relaxed) != 0 { stop::write_report(&mut con.s); close_old_crash_files(&mut con.s); }
    stop::follow_locale();
    if !lines.is_empty() {
        for (pid, uid, l) in &lines {
            let c: String = l.chars().filter(|c| *c as u32 >= 0x20).collect();
            // Drivers and system services write to the kernel log, not to whoever is at the screen.
            if con.s.host.drivers.is_driver(*pid) { klog!("{}", c); continue; }
            if acpisvc::owns(*pid) { acpisvc::line(&c); continue; }
            if *uid == proc::SERVICE_UID {
                // configd is the authority for the system's settings: the kernel applies what it says.
                if proc::init_service("configd") == Some(*pid) {
                    if let Some(r) = c.strip_prefix("configd: apply ") { apply_setting(r); }
                    // It says no to `config set`: whoever typed that is at the screen, and reads why.
                    if let Some((k, _)) = c.strip_prefix("configd: refused ").and_then(|r| r.split_once(" from pid 0: ")) {
                        let said = format!("config: {} not changed: that is not a value the system can use", k);
                        if TEST_SERIAL { serial::write_line(&format!("out: {}", said)); }
                        out.output(alloc::vec![(con.s.me.uid, format!("{}{}", aurora_gfx::provider::style::ERR, said))]);
                    }
                }
                // devd is the authority for restarting drivers started after boot (see udrv.rs).
                if let Some(r) = c.strip_prefix("devd: ") { if proc::init_service("devd") == Some(*pid) { udrv::devd_line(r); } }
                svclog!("{}", c);
                continue;
            }
            // The last words of a daemon with a kernel port (while it runs, its port reads them).
            let daemon = [drivers::stack::NET_UID, pwrport::POWER_UID, acpisvc::ACPI_UID, speechport::SPEECH_UID, printport::PRINT_UID, timeport::TIME_UID, updateport::UPDATE_UID].contains(uid);
            if *uid == udesk::DESKTOP_UID || daemon { klog!("{}", c); continue; }
            if TEST_SERIAL { serial::write_line(&format!("{}: {}", if *pid == con.shell { "out" } else { "proc" }, c)); }
        }
        out.output(lines.into_iter().filter(|&(pid, uid, _)| {
            !(con.s.host.drivers.is_driver(pid) || proc::system_account(uid))
        }).map(|(_, uid, l)| (uid, l)).collect());
    }
    flush_service_log(&mut con.s, false);
}
