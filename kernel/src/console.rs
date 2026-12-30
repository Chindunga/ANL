//! The person's session as the kernel keeps it for the desktop: the shell, held calls and the prompts for them, and
//! the desktop's view of all that (`Provider`).
use super::*;

/// Sessions kept running in the background (fast user switching): (uid, user, shell pid), for `sessions`.
pub(crate) static PARKED: crate::klock::Mutex<Vec<(u32, String, u32)>> = crate::klock::Mutex::new(Vec::new());

/// Hands the scheduler the accounts whose sessions are now parked (their programs get a smaller CPU share).
pub(crate) fn sync_parked() {
    let uids: Vec<u32> = PARKED.lock().iter().map(|p| p.0).collect();
    proc::set_parked(&uids);
    if !uids.is_empty() { serial::write_line(&format!("session: {} session(s) in the background run at 1/{} of their CPU share", uids.len(), proc::PARKED_SHARE_DIV)); }
}

/// Background sessions the admin asked to end; the desktop loop drops their desktops.
pub(crate) static END_SESSIONS: crate::klock::Mutex<Vec<u32>> = crate::klock::Mutex::new(Vec::new());

/// Most sessions signed in at once, the one at the screen included.
pub(crate) const MAX_SESSIONS: usize = 4;

/// Heap that must be free to keep a session in the background (a new desktop takes up to 15 MiB of it).
pub(crate) const SESSION_HEAP_RESERVE: usize = 40 << 20;

/// How long the programs of somebody who signs out have to finish after their windows were closed.
const LEAVE_MS: u64 = 3_000;

/// The session of person `uid` in the background: its shell, with the lines typed for it, and who else it has been.
pub(crate) struct Parked { pub(crate) uid: u32, pub(crate) shell: u32, queue: VecDeque<String>, pub(crate) been: Vec<u32> }

/// The desktop at the screen is replaced: whose it was, and whether their session goes on in the background.
pub(crate) struct Switch { pub(crate) from: u32, pub(crate) keep: bool }

pub(crate) static APP_DENIALS: AtomicU32 = AtomicU32::new(0);

/// The desktop's view of the shell. Commands typed in Terminal go to the
/// user-mode Aura Shell process (`/bin/aush`); everything else the desktop
/// needs (Files, Find, Settings) is answered by the kernel session.
pub(crate) struct Console { pub(crate) s: Sess, pub(crate) queue: VecDeque<String>, pub(crate) shell: u32, pub(crate) fresh_cwd: bool, pub(crate) player: Option<player::Playback>,
    /// The file that the decoder with this pid reads.
    pub(crate) feed: Option<(u32, aush::files::Data)>,
    /// The pictures that are being read, one for the wallpaper and one for a quick look at most, and their files.
    pub(crate) stills: Vec<(still::Still, aush::files::Data)>,
    pub(crate) resource: telemetry::Recorder, pub(crate) ram_total: u64, pub(crate) ram_fixed: u64, pub(crate) shell_restarts: apppkg::Restarts, pub(crate) init_restarts: apppkg::Restarts,
    /// App calls held while the person at the screen decides (the app waits in its call).
    pub(crate) pending: VecDeque<Pending>,
    /// Per-process answers: allowed until the process ends, and refused.
    pub(crate) once: Vec<(u32, u16)>, pub(crate) refused: Vec<(u32, u16)>,
    /// File locks (a waiting lock is a call not answered yet) and change watches.
    pub(crate) locks: fslock::Locks<proc::CallReq>, pub(crate) watches: fslock::Watches,
    /// What Files shows.
    pub(crate) shown: fslock::Shown,
    /// Files programs opened as byte streams (`CALL_OPEN`).
    pub(crate) files: aush::files::Files,
    /// Requests for admin rights waiting for the person at the screen, and processes refused once.
    pub(crate) elev: VecDeque<Elevation>, pub(crate) elev_refused: Vec<u32>, pub(crate) account_ids: Vec<u32>,
    /// Shells of sessions running in the background, with the lines typed for them: (uid, pid, queue).
    pub(crate) parked_shells: Vec<Parked>,
    /// Who else this session has been (`become`): what they started goes on in it, and ends with it.
    pub(crate) been: Vec<u32>,
    /// Set when somebody else signed in or who was there signed out: the desktop loop swaps desktops.
    pub(crate) switch: Option<Switch>,
    /// Who is at the screen signs out: at this time at the latest (ms) their session ends.
    pub(crate) leaving: Option<u64>,
    /// Who was told that their sign-in ends whose session.
    pub(crate) warned: Option<(u32, u32)>,
    /// `CALL_NET_WAIT` calls held until a connection is ready or their time passes, and when they were last
    /// looked at.
    pub(crate) net_waits: Vec<NetWait>, pub(crate) net_waits_ms: u64,
    /// Calls whose work goes on in steps (`aush::jobs`).
    pub(crate) job_waits: Vec<JobWait>,
    /// The shell (0: none) whose line was interrupted before it came to what takes long: that ends as soon as it starts.
    pub(crate) stop_line: u32 }

/// A held call waiting for the person's answer. `detail` says exactly what it would do (the file or call, and the
/// program, when a child runs on an app's behalf), so the prompt names the request, not only the permission.
pub(crate) struct Pending { pub(crate) req: proc::CallReq, pub(crate) perm: apppkg::Perms, pub(crate) app: String, pub(crate) at: u64, pub(crate) detail: String }

impl Console {
    /// Why the backups cannot be changed or made from Settings now: a program holds what they write to. (There is no
    /// program there whose own lock would not count.)
    fn backup_blocked(&mut self, words: &[&str]) -> Option<Vec<String>> {
        if !self.s.cred().admin { return None; }
        let why = self.s.backup_write_blocked(words, &mut |p| self.locks.write_blocked(p, 0).map(|h| format!("{} is locked by process {}", p, h)))?;
        Some(alloc::vec![format!("{}backup: {}", aurora_gfx::provider::style::ERR, why)])
    }

    /// What the desktop would find if it asked now for a permission prompt or an elevation request: when this
    /// changes, `desktopd` is ticked at once (otherwise only when it asked to be).
    pub(crate) fn ui_ask(&self) -> u64 {
        let me = self.s.me.uid;
        let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ me as u64;
        let mut mix = |v: u64| { h ^= v; h = h.wrapping_mul(0x100_0000_01b3); };
        mix(self.pending.len() as u64);
        if let Some(p) = self.pending.iter().find(|p| p.req.uid == me) { mix(p.req.pid as u64); mix(p.perm.0 as u64); }
        mix(self.elev.len() as u64);
        if let Some(e) = self.elev.iter().find(|e| e.req.uid == me) { mix(e.req.pid as u64); }
        h
    }
}

pub(crate) struct Elevation { req: proc::CallReq, program: String, user: String, reason: String, at: u64, tries: u8 }

/// Wrong PINs one elevation request takes before it is refused.
pub(crate) const ELEVATE_TRIES: u8 = 3;

pub(crate) const PROMPT_TIMEOUT_MS: u64 = 120_000;

impl Provider for Console {
    fn between(&mut self) { between_draws(self); }
    fn task_snapshot(&mut self) -> aurora_gfx::provider::TaskSnapshot {
        let c = self.s.cred();
        let mut data = proc::task_snapshot(c.uid, c.admin, self.shell);
        data.ram_total = self.ram_total;
        data.ram_used = self.ram_fixed.saturating_add(data.heap_used).saturating_add(paging::ram_frames().0).min(self.ram_total);
        let host = &self.s.host;
        data.hardware = Some(aurora_gfx::provider::HardwareSnapshot {
            cpu_model: host.cpu.clone(), pci_functions: host.hw.pci.len(), usb_devices: host.hw.usb_count(),
            audio_ready: host.hw.hda.as_ref().is_some_and(|h| h.ready()),
            ethernet: host.hw.nic.as_ref().map(|net| {
                let nic = &net.nic;
                (nic.link_up().then(|| nic.speed()), nic.rx_packets, nic.tx_packets)
            }),
        });
        self.resource.update(&mut data);
        data
    }
    fn task_end(&mut self, pid: u32) -> Result<(), String> {
        let c = self.s.cred();
        proc::end_from_desktop(pid, c.uid, c.admin, self.shell)
    }
    fn services(&mut self) -> Vec<aurora_gfx::provider::ServiceRow> {
        use aurora_gfx::provider::ServiceRow;
        let own = agents::of(self.s.cred().uid).map(|a| ServiceRow::parse(&proc::agent_report(a))).unwrap_or_default();
        own.into_iter().map(|r| ServiceRow { own: true, ..r }).chain(ServiceRow::parse(&proc::service_report())).collect()
    }
    fn service_control(&mut self, verb: &str, name: &str, own: bool) -> Result<String, String> {
        // Asked by the desktop: the rights are the session's, as for `services` and `agents`.
        if !matches!(verb, "start" | "stop" | "restart") { return Err(String::from("no such request")); }
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || own && b == b'.') { return Err(String::from("no such service")); }
        if own {
            let agent = agents::of(self.s.cred().uid).ok_or_else(|| String::from("your service manager is not running"))?;
            if proc::agent_detail(agent, name).is_none() { return Err(format!("you have no service named {}", name)); }
            // From pid 0, which the managers accept as an administrator.
            if !proc::kernel_send(agent, format!("{} {}", verb, name).as_bytes()) { return Err(String::from("your service manager is busy; try again")); }
            return Ok(format!("asked agentd to {} {}", verb, name));
        }
        if !self.s.cred().admin { return Err(String::from("only the admin can control services")); }
        aush::Host::service_control(&mut self.s.host, verb, name)
    }
    fn service_detail(&mut self, name: &str, own: bool) -> Vec<String> {
        let found = if own { agents::of(self.s.cred().uid).and_then(|a| proc::agent_detail(a, name)) } else { proc::service_detail(name) };
        found.unwrap_or_else(|| alloc::vec![format!("Nothing is known about {}", name)])
    }
    fn private_command(&self, line: &str) -> Option<&'static str> { aush::private_command(line) }
    fn secret_at(&self, line: &str) -> Option<usize> { aush::secret_at(line) }
    fn perm_rows(&mut self) -> Vec<aurora_gfx::provider::PermRow> {
        use aurora_gfx::provider::{PermGroup, PermRow};
        let mut rows = self.s.perm_rows();
        let c = self.s.cred();
        let snap = proc::task_snapshot(c.uid, c.admin, self.shell);
        for t in &snap.processes {
            if let Some(r) = rows.iter_mut().find(|r| r.group == PermGroup::Installed && r.name == t.name) { r.running += 1; continue; }
            if let Some(r) = rows.iter_mut().find(|r| r.group == PermGroup::BuiltIn && r.name.eq_ignore_ascii_case(&t.name)) { r.running += 1; continue; }
            if rows.iter().any(|r| r.group == PermGroup::Process && r.name == t.name) {
                if let Some(r) = rows.iter_mut().find(|r| r.group == PermGroup::Process && r.name == t.name) { r.running += 1; }
                continue;
            }
            let note = if t.name == "aush" || t.owner == "system" { String::from("System service, fixed rights") } else { format!("Program run by {}, signed by the build key", t.owner) };
            rows.push(PermRow { icon: String::new(), name: t.name.clone(), title: t.name.clone(), group: PermGroup::Process, note, version: String::new(), declared: 0, user: 0, allow: 0, deny: 0, running: 1, locked: true });
        }
        rows
    }
    fn set_user_perm(&mut self, app: &str, perm: u16, on: bool) -> Result<(), String> {
        self.s.set_user_permission(app, perm, on)?;
        // Switching a permission off in Settings also ends any "Allow this time" the app's processes hold for it.
        if !on {
            let before = self.once.len();
            self.once.retain(|(pid, m)| !(*m & perm != 0 && proc::app_of(*pid).is_some_and(|(a, _)| a == app)));
            if self.once.len() != before { serial::write_line(&format!("[ ok ] prompt: {} lost {} for this run too", app, apppkg::Perms(perm).name())); }
        }
        Ok(())
    }
    fn set_system_perm(&mut self, app: &str, perm: u16, state: u8) -> Result<(), String> { self.s.set_system_permission(app, perm, state) }
    fn pkg_rows(&mut self) -> Vec<aurora_gfx::provider::PkgRow> { self.s.software_rows() }
    fn pkg_history(&mut self) -> Vec<String> { self.s.software_history() }
    fn update_note(&mut self) -> Option<aurora_gfx::provider::UpdateNote> { self.s.update_note() }
    fn updates_check(&mut self) -> Result<(), String> { updateport::check() }
    fn backup(&mut self, args: &str) -> Vec<String> {
        let words: Vec<&str> = args.split_whitespace().collect();
        if let Some(path) = self.s.restore_lock_scope(&words) {
            if self.locks.write_tree_blocked(&path, 0).is_some() {
                return alloc::vec![format!("{}backup: a file in the restore destination is locked by another program", aurora_gfx::provider::style::ERR)];
            }
        }
        self.backup_blocked(&words).unwrap_or_else(|| self.s.backup_view(args))
    }
    fn backup_state(&mut self) -> aurora_gfx::provider::Backups { self.s.backup_state() }
    fn backup_on(&mut self, disk: &str, pass: &str) -> Vec<String> {
        let words = ["to", disk, pass];
        self.backup_blocked(&words).unwrap_or_else(|| self.s.backup_ask(&words))
    }
    fn file_do(&mut self, what: aurora_gfx::provider::FileDo, path: &str, to: &str) -> Result<bool, String> {
        // Desktop actions have the session's DAC/MAC rights, but do not
        // own any user process's locks (including the shell's locks).
        let locks = &self.locks;
        self.s.file_do_checked(what, path, to, &mut |p, tree| {
            let held = if tree { locks.write_tree_blocked(p, 0) } else { locks.write_blocked(p, 0) };
            if held.is_some() { Err(String::from("a file in this operation is locked by another program")) } else { Ok(()) }
        })
    }
    fn file_work(&mut self) -> Result<Option<aurora_gfx::provider::FileWork>, String> { self.s.file_work() }
    fn file_stop(&mut self) { self.s.file_stop() }
    fn file_went(&self) -> String { self.s.file_went() }
    fn picture_part(&mut self, at: u32, data: &[u8], last: bool) -> Result<String, String> { self.s.picture_part(at, data, last) }
    fn backdrop(&mut self, path: &str, w: u32, h: u32) -> Result<(), String> {
        self.drop_still(still::For::Wallpaper);
        let abs = self.s.abs(path);
        self.s.wallpaper_file(&abs)?;
        self.open_still(&abs, w, h, still::For::Wallpaper)
    }
    fn glance(&mut self, path: &str, w: u32, h: u32) -> Result<aurora_gfx::provider::Glance, String> {
        self.drop_still(still::For::Look);
        // (The session looks at what the person may see.)
        let g = self.s.glance(path, w, h)?;
        if g == aurora_gfx::provider::Glance::Picture { let abs = self.s.abs(path); self.open_still(&abs, w, h, still::For::Look)?; }
        Ok(g)
    }
    fn preview(&mut self, path: &str, w: u32, h: u32) -> Result<(), String> {
        self.drop_still(still::For::Preview);
        self.s.preview(path, w, h)?;
        if path.is_empty() { return Ok(()); }
        let abs = self.s.abs(path);
        self.open_still(&abs, w, h, still::For::Preview)
    }
    fn set_volume(&mut self, percent: u8, muted: bool) { aush::Host::set_volume(&mut self.s.host, percent, muted); }
    fn next_keyboard(&mut self) { crate::keyboard::next_layout(); }
    fn keep(&mut self, key: &str, value: &str) -> Result<(), String> { self.s.keep_look(key, value) }
    fn keep_windows(&mut self, list: &str) -> Result<(), String> { self.s.keep_windows(list) }
    fn config(&mut self) -> Vec<(String, String)> { Provider::config(&mut self.s) }
    fn config_set(&mut self, key: &str, value: &str) -> Result<String, String> { Provider::config_set(&mut self.s, key, value) }
    fn pkg_install(&mut self, name: &str, system: bool) -> Result<String, String> { Provider::pkg_install(&mut self.s, name, system) }
    fn pkg_install_file(&mut self, path: &str, system: bool) -> Result<String, String> { Provider::pkg_install_file(&mut self.s, path, system) }
    fn pkg_remove(&mut self, name: &str) -> Result<String, String> { self.s.remove_app(name) }
    fn pkg_rollback(&mut self, name: &str) -> Result<String, String> { self.s.rollback_package(name) }
    fn wifi_networks(&mut self) -> Vec<String> {
        use drivers::stack::ipc as ni;
        let Some(n) = self.s.host.hw.nic.as_mut() else { return Vec::new() };
        let Ok((_, t)) = n.wifi(ni::WIFI_SCAN, &[]) else { return Vec::new() };
        t.lines().filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            if f.len() < 6 || f[0] == "(hidden)" { return None; }
            let known = n.wifi_known.iter().any(|(s, _)| s == f[0].as_bytes());
            Some(format!("{}\t{}\t{}\t{}\t{}", f[0], f[3], (f[4] != "open") as u8, f[5], known as u8))
        }).collect()
    }
    fn wifi_join(&mut self, ssid: &str, pass: &str) -> Result<String, String> {
        let n = self.s.host.hw.nic.as_mut().ok_or_else(|| String::from("no network adapter"))?;
        n.wifi_join(ssid.as_bytes(), pass.as_bytes())
    }
    fn wifi_leave(&mut self) -> bool {
        self.s.host.hw.nic.as_mut().is_some_and(|n| matches!(n.wifi(drivers::stack::ipc::WIFI_LEAVE, &[]), Ok((1, _))))
    }
    fn wifi_known(&mut self) -> Vec<String> {
        let Some(n) = self.s.host.hw.nic.as_ref() else { return Vec::new() };
        n.wifi_known.iter().map(|(s, k)| format!("{}\t{}", String::from_utf8_lossy(s).chars().map(|c| if c.is_control() { '?' } else { c }).collect::<String>(), k.name())).collect()
    }
    fn wifi_forget(&mut self, ssid: &str) -> Result<String, String> {
        let n = self.s.host.hw.nic.as_mut().ok_or_else(|| String::from("no network adapter"))?;
        match n.wifi_forget(ssid.as_bytes())? { true => Ok(format!("Forgot '{}'", ssid)), false => Err(format!("'{}' is not remembered", ssid)) }
    }
    fn wifi_status(&mut self) -> String {
        let Some(n) = self.s.host.hw.nic.as_mut() else { return String::from("No network adapter") };
        match n.wifi(drivers::stack::ipc::WIFI_STATUS, &[]) {
            // netd's first line, e.g. "wifi: connected to 'X' (WPA2-Personal, CCMP), bssid ..., channel 6, -42 dBm, ...".
            // Shown without the BSSID, association id and time: "Connected to 'X' (WPA2-Personal, CCMP), channel 6, -42 dBm".
            Ok((1, t)) => {
                let l = t.lines().next().unwrap_or("").trim_start_matches("wifi: ");
                let l: String = l.split(", ").filter(|p| !p.starts_with("bssid ") && !p.starts_with("association id ") && !p.ends_with(" s")).collect::<Vec<_>>().join(", ");
                let mut c = l.chars();
                c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
            }
            Ok(_) => String::from("Not connected"),
            Err(e) => e,
        }
    }
    fn printers(&mut self) -> Vec<aurora_gfx::provider::PrinterRow> { Provider::printers(&mut self.s) }
    fn printers_found(&mut self) -> aurora_gfx::provider::PrinterSearch { self.s.printers_found() }
    fn printer_do(&mut self, what: &str) -> Result<String, String> { self.s.printer_do(what) }
    fn print_file(&mut self, path: &str, printer: &str, how: &str) -> Result<String, String> { Provider::print_file(&mut self.s, path, printer, how) }
    fn start_app(&mut self, app: &str, file: &str) -> Result<(), String> { Provider::start_app(&mut self.s, app, file) }
    fn opener(&mut self, ending: &str) -> Option<String> { self.s.opener(ending) }
    fn app_face(&mut self, app: &str) -> Option<aurora_gfx::provider::AppFace> { self.s.app_face(app) }
    fn package_at(&mut self, path: &str) -> Result<aurora_gfx::provider::PkgRow, String> { self.s.package_info(path) }
    fn pending_prompt(&mut self) -> Option<aurora_gfx::provider::PromptReq> {
        // Only the person at the screen answers for their own programs; others wait for their person to return.
        let me = self.s.me.uid;
        let i = self.pending.iter().position(|p| p.req.uid == me)?;
        if i != 0 { let p = self.pending.remove(i).unwrap(); self.pending.push_front(p); }
        let p = self.pending.front()?;
        let what = if p.detail.is_empty() { String::from(p.perm.describe()) } else { format!("{} ({})", p.perm.describe(), p.detail) };
        Some(aurora_gfx::provider::PromptReq { app: p.app.clone(), perm: p.perm.0, what })
    }
    fn answer_prompt(&mut self, a: aurora_gfx::provider::Answer) {
        use aurora_gfx::provider::Answer;
        if self.pending.front().is_none_or(|p| p.req.uid != self.s.me.uid) { return; }
        let Some(p) = self.pending.pop_front() else { return };
        let pid = p.req.pid;
        match a {
            Answer::Always => { if let Err(e) = self.s.set_user_permission(&p.app, p.perm.0, true) { serial::write_line(&format!("[fail] prompt: {}", e)); } else { serial::write_line(&format!("[ ok ] prompt: {} may always {}", p.app, p.perm.name())); } }
            Answer::Once => { self.once.push((pid, p.perm.0)); serial::write_line(&format!("[ ok ] prompt: {} may {} until it exits", p.app, p.perm.name())); }
            Answer::Deny => { self.refused.push((pid, p.perm.0)); serial::write_line(&format!("[ ok ] prompt: {} refused {}", p.app, p.perm.name())); }
        }
        self.replay_pending(p.req);
    }
    fn pending_elevation(&mut self) -> Option<aurora_gfx::provider::ElevateReq> {
        let me = self.s.me.uid;
        let i = self.elev.iter().position(|e| e.req.uid == me)?;
        if i != 0 { let e = self.elev.remove(i).unwrap(); self.elev.push_front(e); }
        let e = self.elev.front()?;
        Some(aurora_gfx::provider::ElevateReq { program: aurora_gfx::text::plain(&e.program, 48), pid: e.req.pid, user: e.user.clone(), reason: e.reason.clone() })
    }
    fn answer_elevation(&mut self, pin: Option<&str>) -> Result<(), String> {
        if self.elev.front().is_none_or(|e| e.req.uid != self.s.me.uid) { return Ok(()); }
        let Some(e) = self.elev.front_mut() else { return Ok(()) };
        let (pid, program) = (e.req.pid, e.program.clone());
        let Some(pin) = pin else {
            self.refuse_elevation("the person at the screen refused");
            return Ok(());
        };
        // The PIN itself is never logged.
        match self.s.confirm_admin(pin) {
            Ok((uid, name)) => {
                let e = self.elev.pop_front().unwrap();
                if !proc::elevate(pid, uid, &name) { return Ok(()); }
                serial::write_line(&format!("[ ok ] elevate: {} (pid {}) now has admin rights (real user {})", program, pid, e.user));
                self.s.audit(Some(&e.user), &format!("elevation granted: {} (pid {}) runs with {}'s rights: {}", program, pid, name, e.reason));
                self.answer_later(&e.req, "ok");
                Ok(())
            }
            Err(why) => {
                e.tries += 1;
                serial::write_line(&format!("[deny] elevate: {} for {} (pid {}), try {} of {}", why, program, pid, e.tries, ELEVATE_TRIES));
                if self.elev.front().is_some_and(|e| e.tries >= ELEVATE_TRIES) || why.contains("try again") || why.contains("paused") {
                    self.refuse_elevation("too many wrong PINs");
                }
                Err(why)
            }
        }
    }
    fn user_name(&self) -> String { self.s.user_name() }
    fn is_admin(&self) -> bool { self.s.is_admin() }
    fn home(&self) -> String { Provider::home(&self.s) }
    fn prompt(&self) -> String { self.s.prompt() }
    fn list(&mut self, p: &str) -> Result<Vec<Item>, String> { self.s.list(p) }
    fn read_text(&mut self, p: &str) -> Result<String, String> { self.s.read_text(p) }
    fn is_dir(&mut self, p: &str) -> Option<bool> { self.s.is_dir(p) }
    fn watch_files(&mut self, shown: &str, counted: &[String]) {
        // What changed until now it is about to read.
        self.tell_changes();
        self.shown = fslock::Shown { at: self.s.abs(shown), counted: counted.iter().map(|c| self.s.abs(c)).collect(), waits: true, changed: false };
        self.s.fs.track_changes(true);
    }
    fn search(&mut self, q: &str, n: usize) -> Vec<Found> { self.s.search(q, n) }
    fn run(&mut self, line: &str) -> Run {
        if line.trim().is_empty() { return Run::default(); }
        if TEST_SERIAL { serial::write_line(&format!("cmd: {}{}", self.s.prompt(), aush::trace_line(line))); }
        #[cfg(feature = "test-serial")]
        if let Some(what) = line.trim().strip_prefix("kselftest ") {
            if what == "iommu" { iommu_selftest(self); }
            else if what == "gpu-stall" { serial::write_line(&format!("kselftest: gpu-stall: {}", if crate::udrv::drill_display() { "told the display driver" } else { "no display driver" })); }
            else if let Some(a) = what.strip_prefix("fault ") {
                serial::write_line(&format!("kselftest: {}", faultinj::command(a)));
                if a.trim() == "status" { let (u, t) = paging::ram_frames(); serial::write_line(&format!("kselftest: fault: frames {} KiB used of {} KiB", u / 1024, t / 1024)); }
            }
            else if let Some(a) = what.strip_prefix("freeze ").or(what.strip_prefix("thaw ")) {
                let stop = what.starts_with("freeze");
                let ok = a.trim().parse().is_ok_and(|p| proc::freeze(p, stop));
                serial::write_line(&format!("kselftest: {} pid {}: {}", if stop { "freeze" } else { "thaw" }, a.trim(), if ok { "done" } else { "no such process" }));
            }
            // The kernel asks a file-system server for the same folder again and again, lending it CPU 0 each time.
            else if let Some(p) = what.strip_prefix("list ") {
                let n = (0..300).filter(|_| self.s.list(p.trim()).is_ok()).count();
                serial::write_line(&format!("kselftest: {} read {} times", p.trim(), n));
            }
            else { harden_selftest::run(what); }
        }
        if proc::alive(self.shell) {
            self.queue.push_back(String::from(line));
            Run::default()
        } else {
            // The user-mode shell is being restarted: fall back to the kernel interpreter.
            self.s.run(line)
        }
    }
    fn interrupt(&mut self) -> usize {
        self.s.host.jobs.retain(|p| proc::alive(*p));
        let n = proc::interrupt(&self.s.host.jobs, self.s.me.uid);
        serial::write_line(&format!("[ ok ] terminal: ctrl-c sent SIGINT to {} program(s)", n));
        // A long call the shell waits in ends too.
        let mut calls = 0;
        for w in self.job_waits.iter().filter(|w| w.req.pid == self.shell) { self.s.job_stop(w.job); calls += 1; }
        if calls > 0 { serial::write_line(&format!("[ ok ] terminal: ctrl-c stops {} call(s)", calls)); }
        // It may still be on its way to one, and lines typed ahead are not run any more. (What Settings asked for is.)
        else if !proc::waiting_input(self.shell) { self.stop_line = self.shell; }
        let typed = self.queue.len();
        self.queue.retain(|l| ["a11y ", "locale ", "keyboard "].iter().any(|s| l.starts_with(s)));
        let left_out = typed - self.queue.len();
        if left_out > 0 { serial::write_line(&format!("[ ok ] terminal: ctrl-c left out {} line(s) not started", left_out)); }
        n + calls
    }
    fn job_control(&mut self, stop: bool) -> usize {
        self.s.host.jobs.retain(|p| proc::alive(*p));
        let sig = if stop { sysabi::SIGTSTP } else { sysabi::SIGCONT };
        let n = proc::signal_jobs(&self.s.host.jobs, self.s.me.uid, sig);
        serial::write_line(&format!("[ ok ] terminal: {} sent {} to {} program(s)", if stop { "ctrl-z" } else { "fg" }, if stop { "SIGTSTP" } else { "SIGCONT" }, n));
        n
    }
    fn free_text(&mut self) -> String { self.s.free_text() }
    fn free_text_at(&mut self, p: &str) -> String { self.s.free_text_at(p) }
    fn volumes(&mut self) -> Vec<aurora_gfx::provider::Vol> { self.s.volumes() }
    fn sphere_note(&mut self, p: &str) -> String { self.s.sphere_note(p) }
    fn about(&mut self) -> Vec<(String, String)> { self.s.about() }
    fn health(&mut self) -> Vec<aurora_gfx::provider::Health> { self.s.health() }
    fn complete(&self, pre: &str) -> Vec<String> { self.s.complete(pre) }
    fn accounts(&self) -> Vec<aurora_gfx::provider::Person> { self.s.accounts() }
    fn sign_in_mode(&self) -> aurora_gfx::provider::SignInMode { self.s.sign_in_mode() }
    fn can_reset_setup_code(&self) -> bool { self.s.can_reset_setup_code() }
    fn reset_setup_code(&mut self, recovery_code: &str) -> Result<aurora_gfx::provider::SetupCode, String> {
        self.s.reset_setup_code(recovery_code)
    }
    fn enroll_admin(&mut self, code: &str, password: &str, confirmation: &str) -> Result<(), String> {
        self.s.enroll_admin(code, password, confirmation)
    }
    fn sign_in(&mut self, user: &str, pin: &str) -> Result<(), String> {
        // They asked for the end of their session, and their programs still had a moment.
        if self.leaving.is_some() { self.end_session_here(); }
        let before = self.s.me.uid;
        let real = before != aush::NOBODY;
        // A parked session whose shell has ended is gone (sign-in then locks its file key); its desktop is
        // reused if that person signs in again.
        self.parked_shells.retain(|p| proc::alive(p.shell));
        // Two statements: a guard taken inside one lives until its end, and `alive` takes SCHED.
        let pids: Vec<u32> = PARKED.lock().iter().map(|p| p.2).collect();
        let ended: Vec<u32> = pids.into_iter().filter(|&p| !proc::alive(p)).collect();
        PARKED.lock().retain(|p| !ended.contains(&p.2));
        sync_parked();
        // Fast user switching: the previous person's shell and programs keep running, their desktop is kept.
        // A desktop takes 10 to 15 MiB of kernel heap: keep a session only with room to spare.
        // Block-cache blocks count as room: the cache is sized from free heap and gives way as it falls.
        let (used, total) = heap::stats();
        let free = total.saturating_sub(used) + BC_BLOCKS.load(Ordering::Relaxed) as usize * aurafs::BLOCK;
        let room = free >= SESSION_HEAP_RESERVE && self.parked_shells.len() + 1 < MAX_SESSIONS && !(real && crate::faultinj::fail(crate::faultinj::Point::SessionRoom));
        // Bringing back a parked session swaps one desktop for another: it needs no new room and adds no session.
        let to = self.s.accounts.iter().find(|a| a.name == user).map(|a| a.uid);
        let returning = to.is_some_and(|u| self.parked_shells.iter().any(|p| p.uid == u));
        // Without room the session ends that has been in the background longest (or the one at the screen), but not
        // before who signs in knows.
        let over = to.filter(|&u| real && u != before && !returning && !room).map(|u| (u, self.parked_shells.first().map_or(before, |p| p.uid)));
        if let Some((_, whose)) = over.filter(|_| self.warned != over) {
            self.warned = over;
            let name = self.s.accounts.iter().find(|a| a.uid == whose).map_or("", |a| a.name.as_str());
            serial::write_line(&format!("session: {} KiB of heap free or cached, {} session(s) in the background; a sign-in now ends one", free / 1024, self.parked_shells.len()));
            return Err(format!("This closes what {} has open. Enter your PIN again to go on.", name));
        }
        // The keys of background sessions and of the person signed in so far survive the sign-in.
        self.s.keep_keys = self.parked_shells.iter().map(|p| p.uid).chain(real.then_some(before)).collect();
        let r = Provider::sign_in(&mut self.s, user, pin);
        self.s.keep_keys = self.parked_shells.iter().map(|p| p.uid).collect();
        r?;
        self.warned = None;
        let (uid, name) = (self.s.me.uid, self.s.me.name.clone());
        if uid != before && (real || returning) {
            self.end_recording();
            self.drop_stills();
            let whose = over.map(|o| o.1);
            let keep = real && whose != Some(before) && self.shell != u32::MAX && proc::alive(self.shell);
            let q = core::mem::take(&mut self.queue);
            if keep { self.parked_shells.push(Parked { uid: before, shell: self.shell, queue: q, been: core::mem::take(&mut self.been) }); }
            else if real { self.end_programs(before); self.s.end_work_of(before); self.s.fs.lock(before); }
            self.shell = u32::MAX;
            // (Only now, when it is settled who still has a session: nothing of theirs may end with it.)
            if let Some(o) = whose.filter(|&o| o != before) { let _ = aush::Host::end_session(&mut self.s.host, o); self.background_over(o); }
            if let Some(i) = self.parked_shells.iter().position(|p| p.uid == uid) {
                let p = self.parked_shells.remove(i);
                if proc::alive(p.shell) { (self.shell, self.queue, self.been) = (p.shell, p.queue, p.been); SHELL_PID.store(p.shell, Ordering::Relaxed); }
            }
            if self.shell == u32::MAX {
                self.shell_restarts = apppkg::Restarts::new(SHELL_RESTART_LIMIT, SHELL_RESTART_WINDOW_MS);
                SHELL_GAVE_UP.store(false, Ordering::Relaxed);
                start_shell(self);
                self.fresh_cwd = true;
            }
            self.s.keep_keys = self.parked_shells.iter().map(|p| p.uid).collect();
            *PARKED.lock() = self.parked_shells.iter().map(|p| (p.uid, self.s.accounts.iter().find(|a| a.uid == p.uid).map(|a| a.name.clone()).unwrap_or_default(), p.shell)).collect();
            sync_parked();
            self.switch = Some(Switch { from: before, keep });
            agents::signed_in(uid, &name, self.shell);
            return Ok(());
        }
        // The same person, or the first one here since the start or since somebody signed out.
        if uid != before { self.queue.clear(); self.drop_prompts(); self.drop_stills(); }
        if self.shell != u32::MAX { proc::set_user(self.shell, uid, &name); }
        else { self.shell_restarts = apppkg::Restarts::new(SHELL_RESTART_LIMIT, SHELL_RESTART_WINDOW_MS); SHELL_GAVE_UP.store(false, Ordering::Relaxed); start_shell(self); }
        agents::signed_in(uid, &name, self.shell);
        // The shell's next call starts in the new user's home.
        if uid != before { self.fresh_cwd = true; }
        Ok(())
    }
    /// The programs have heard that their windows are closed: they get a moment to write down what they keep.
    fn sign_out(&mut self) -> Result<(), String> {
        if self.s.me.uid == aush::NOBODY { return Err(String::from("nobody is signed in")); }
        self.leaving = Some(arch::idt::TICKS.load(Ordering::Relaxed) * 10 + LEAVE_MS);
        Ok(())
    }
    fn switching(&self) -> bool { self.switch.is_some() }
    fn power(&mut self, a: aurora_gfx::provider::Power) -> Result<(), String> { Provider::power(&mut self.s, a) }
    fn media_open(&mut self, path: &str) -> Result<aurora_gfx::provider::MediaInfo, String> {
        if let Some(mut old) = self.player.take() { old.stop(); }
        let abs = self.s.abs(path);
        let Some(image) = program("mediad") else { return Err(String::from("the media decoder is not installed")) };
        // (While the window is made, so that the sound does not wait for it.)
        if let Some(l) = self.s.host.hw.hda.as_mut().and_then(runtime_pm::hda_wake) { serial::write_line(&l); }
        let (size, data) = self.take_up(&abs)?;
        let pb = match player::Playback::open(&abs, size, &image) {
            Ok(pb) => pb,
            Err(e) => { self.let_go(data); return Err(e); }
        };
        if let Some((_, old)) = self.feed.replace((pb.pid(), data)) { self.let_go(old); }
        serial::write_line(&format!("[ ok ] player: decoding in mediad (pid {}, uid {}, console/memory/messages only); it reads {} ({} KiB) as it plays", pb.pid(), player::MEDIA_UID, abs, size / 1024));
        // The details follow once mediad has read the file (`media_info_of`, from the event loop).
        let info = aurora_gfx::provider::MediaInfo { title: String::from(abs.rsplit('/').next().unwrap_or("")), video: String::from("Opening..."), audio: String::new(), output: String::new(), dur_ms: 0 };
        self.player = Some(pb);
        Ok(info)
    }
}

impl Console {
    /// Opens a file for a decoder. A long one is held, and read in parts when they are wanted.
    fn take_up(&mut self, path: &str) -> Result<(u64, aush::files::Data), String> {
        let c = self.s.cred();
        let size = self.s.fs.stat(&c, path).map_err(|e| String::from(e.as_str()))?.size;
        let held = if size < aush::files::IN_PARTS_FROM { Err(aurafs::FsError::Unsupported) } else { self.s.fs.hold(&c, path) };
        match held {
            Ok(h) => Ok((h.size, aush::files::Data::Held(h))),
            Err(aurafs::FsError::Unsupported) => { let d = self.s.fs.read_file(&c, path).map_err(|e| String::from(e.as_str()))?; Ok((d.len() as u64, aush::files::Data::Whole(d))) }
            Err(e) => Err(String::from(e.as_str())),
        }
    }
    fn let_go(&mut self, d: aush::files::Data) { if let aush::files::Data::Held(h) = d { self.s.fs.release(h); } }

    /// Brings the parts of the Player's file that its decoder wants now. The file is held as long as the Player has it.
    pub(crate) fn feed_player(&mut self) {
        let Some((pid, data)) = self.feed.take() else { return };
        // Closed meanwhile, or another file was opened.
        let Some(mut pb) = self.player.take_if(|p| p.pid() == pid && p.reads()) else { self.let_go(data); return };
        pb.supply(|at, n| self.part(&data, at, n));
        self.player = Some(pb);
        self.feed = Some((pid, data));
    }

    /// Brings the part of a long document that the print service wants now, and gives back the files it is done with.
    pub(crate) fn feed_printer(&mut self) {
        let loose = printport::take_loose();
        if !loose.is_empty() { klog!("[ ok ] print: the files of {} long document(s) are not held any longer", loose.len()); }
        for h in loose { self.s.fs.release(h); }
        printport::supply(|h, at, n| self.s.fs.held_read(h, at, n).ok());
    }

    /// At most `n` bytes of a file, from `at`.
    fn part(&mut self, data: &aush::files::Data, at: u64, n: usize) -> Result<Vec<u8>, String> {
        match data {
            aush::files::Data::Whole(d) => Ok(d.get(at as usize..).map_or(Vec::new(), |d| d[..n.min(d.len())].to_vec())),
            aush::files::Data::Held(h) => self.s.fs.held_read(h, at, n).map_err(|e| String::from(e.as_str())),
            // (What is being written is not opened to be read.)
            _ => Ok(Vec::new()),
        }
    }

    /// Starts reading a picture of the person's, whose right to it was looked at; `poll_still` has the end of it.
    fn open_still(&mut self, abs: &str, w: u32, h: u32, what: still::For) -> Result<(), String> {
        let Some(image) = program("mediad") else { return Err(String::from("the media decoder is not installed")) };
        let (size, data) = self.take_up(abs)?;
        match still::Still::open(size, &image, w, h, what) {
            Ok(st) => {
                // (Of small ones there are as many as a folder has.)
                let whose = if what == still::For::Look { "quick look" } else { "wallpaper" };
                if what != still::For::Preview { serial::write_line(&format!("[ ok ] {}: a picture of {} KiB is read in mediad (pid {}, uid {}, console/memory/messages only) for {}x{}", whose, size / 1024, st.pid(), player::MEDIA_UID, w, h)); }
                self.stills.push((st, data));
                Ok(())
            }
            Err(e) => { self.let_go(data); Err(e) }
        }
    }
    /// Gives up the picture that is being read for this, if there is one.
    fn drop_still(&mut self, what: still::For) { if let Some(i) = self.stills.iter().position(|s| s.0.what == what) { let (_, d) = self.stills.swap_remove(i); self.let_go(d); } }
    /// Gives up all of them: another person comes.
    pub(crate) fn drop_stills(&mut self) { for (_, d) in core::mem::take(&mut self.stills) { self.let_go(d); } }

    /// The pictures go on: brings their files, and once `mediad` has read one returns it with where the pixels are.
    pub(crate) fn poll_still(&mut self) -> Option<(still::Still, Result<still::Got, String>)> {
        let mut over = None;
        for (mut st, data) in core::mem::take(&mut self.stills) {
            if over.is_some() { self.stills.push((st, data)); continue; }
            let r = match st.supply(|at, n| self.part(&data, at, n)) { Ok(()) => st.ready(), Err(e) => Some(Err(format!("it cannot be read: {e}"))) };
            match r { None => self.stills.push((st, data)), Some(r) => { self.let_go(data); over = Some((st, r)); } }
        }
        over
    }
}

/// What the Player shows about a file `mediad` has read, and the log line for it.
pub(crate) fn media_info_of(pb: &player::Playback, hda: Option<&usnd::Hda>) -> aurora_gfx::provider::MediaInfo {
    let hda = hda.filter(|h| h.ready());
    let output = if pb.native_video() {
        if hda.is_some() && pb.native_audio() { String::from("Native software video, HD Audio clock") }
        else if pb.native_audio() { String::from("Native software video, no sound card, timer clock") }
        else { String::from("Native software video, timer clock") }
    }
        else { match &hda { Some(h) => format!("HD Audio, {}", h.pin_kind), None => String::from("No sound card, timer clock") } };
    let info = aurora_gfx::provider::MediaInfo { title: String::from(pb.path.rsplit('/').next().unwrap_or("")), video: pb.video_text(), audio: pb.audio_text(), output, dur_ms: pb.duration_ms() };
    serial::write_line(&format!("[ ok ] player: open {} ({} KiB): video [{}] audio [{}] -> {} , {} ms", pb.path, pb.size / 1024, info.video, info.audio, info.output, info.dur_ms));
    info
}

impl Console {
    /// Re-serves held requests after an answer (or when the person at the screen changes).
    fn replay_pending(&mut self, first: proc::CallReq) {
        let mut all = alloc::vec![first];
        all.extend(self.pending.drain(..).map(|p| p.req));
        for r in all { if proc::alive(r.pid) { let _ = serve(self, r); } }
    }

    /// Drops prompts for processes that ended, and refuses prompts nobody answered.
    pub(crate) fn prompt_housekeeping(&mut self, now_ms: u64) {
        self.pending.retain(|p| proc::alive(p.req.pid));
        self.once.retain(|(pid, _)| proc::alive(*pid));
        self.refused.retain(|(pid, _)| proc::alive(*pid));
        self.elev.retain(|e| proc::alive(e.req.pid));
        self.elev_refused.retain(|pid| proc::alive(*pid));
        if self.elev.front().is_some_and(|e| now_ms.saturating_sub(e.at) > PROMPT_TIMEOUT_MS) { self.refuse_elevation("no answer within 120 s"); }
        // Accounts `setuid` may switch to.
        let ids: Vec<u32> = self.s.accounts.iter().map(|a| a.uid).collect();
        if ids != self.account_ids {
            let list: Vec<(u32, &str)> = self.s.accounts.iter().map(|a| (a.uid, a.name.as_str())).collect();
            proc::set_accounts(&list);
            self.account_ids = ids;
        }
        if self.pending.front().is_some_and(|p| now_ms.saturating_sub(p.at) > PROMPT_TIMEOUT_MS) {
            serial::write_line("[warn] prompt: no answer within 120 s, refused");
            Provider::answer_prompt(self, aurora_gfx::provider::Answer::Deny);
        }
    }

    /// Refuses the elevation request at the front, and any later one from the same process.
    fn refuse_elevation(&mut self, why: &str) {
        let Some(e) = self.elev.pop_front() else { return };
        serial::write_line(&format!("[deny] elevate: {} (pid {}) refused: {}", e.program, e.req.pid, why));
        self.s.audit_denial(Some(&e.user), &format!("elevation refused: {} (pid {}): {}", e.program, e.req.pid, why));
        self.elev_refused.push(e.req.pid);
        self.answer_later(&e.req, &format!("{}{} {}", aurora_gfx::provider::style::ERR, proc::sysabi::Errno::Perm as i32, why));
    }

    /// `CALL_ELEVATE` from a program: refused at once, or held for the person at the screen.
    pub(crate) fn ask_elevation(&mut self, req: proc::CallReq, reason: &str, is_shell: bool) {
        use proc::sysabi::Errno;
        let program = proc::app_of(req.pid).map(|x| x.0).unwrap_or_default();
        let no = |con: &mut Console, e: Errno, why: &str| {
            serial::write_line(&format!("[deny] elevate: {} (pid {}): {}", program, req.pid, why));
            con.s.audit_denial(None, &format!("elevation refused: {} (pid {}): {}", program, req.pid, why));
            con.answer_later(&req, &format!("{}{} {}", aurora_gfx::provider::style::ERR, e as i32, why));
        };
        let me = self.s.me.uid;
        if req.uid == 0 { self.answer_later(&req, "ok"); return; }
        if is_shell { return no(self, Errno::Perm, "the shell signs in with `become admin`"); }
        if proc::is_app(req.pid) { return no(self, Errno::Perm, "installed apps cannot ask for admin rights"); }
        if proc::filtered(req.pid) { return no(self, Errno::Perm, "a process with a system-call filter cannot ask for admin rights"); }
        if proc::veil_of(req.pid).is_some() { return no(self, Errno::Perm, "a process with path limits cannot ask for admin rights"); }
        if req.uid != me || me == 65534 || proc::ids_of(req.pid).is_none_or(|(r, _, _)| r != me) {
            return no(self, Errno::Perm, "only the signed-in person's own programs can ask");
        }
        if self.elev_refused.contains(&req.pid) { return no(self, Errno::Perm, "already refused once; run the program again to ask"); }
        if self.elev.iter().any(|e| e.req.pid == req.pid) { return no(self, Errno::Again, "a request of this process is already waiting"); }
        if self.elev.len() >= 4 { return no(self, Errno::Again, "too many requests waiting"); }
        let reason = aurora_gfx::text::plain(reason, sysabi::ELEVATE_REASON_MAX);
        let user = self.s.me.name.clone();
        serial::write_line(&format!("[ ok ] elevate: {} (pid {}) asks for admin rights: {}", program, req.pid, reason));
        self.s.audit(Some(&user), &format!("elevation asked: {} (pid {}): {}", program, req.pid, reason));
        self.elev.push_back(Elevation { req, program, user, reason, at: arch::idt::TICKS.load(Ordering::Relaxed) * 10, tries: 0 });
    }

    /// Every pass: ends the session of who signed out, once their programs are done or had their time.
    pub(crate) fn leave_pass(&mut self) {
        let Some(at) = self.leaving else { return };
        let me = self.s.me.uid;
        let stays = [self.shell, agents::of(me).unwrap_or(self.shell)];
        let done = core::iter::once(&me).chain(&self.been).all(|u| proc::of_uid(*u).iter().all(|p| stays.contains(&p.0)));
        if done || arch::idt::TICKS.load(Ordering::Relaxed) * 10 >= at { self.end_session_here(); }
    }

    /// The session at the screen is over, and nobody is there.
    fn end_session_here(&mut self) {
        self.leaving = None;
        let from = self.s.me.uid;
        if from == aush::NOBODY { return; }
        self.end_recording();
        self.drop_stills();
        self.end_programs(from);
        let name = self.s.sign_out();
        serial::write_line(&format!("session: {} signed out, their files are locked", name));
        self.switch = Some(Switch { from, keep: false });
    }

    /// Ends what person `uid` at the screen has running.
    fn end_programs(&mut self, uid: u32) {
        self.queue.clear();
        self.drop_prompts();
        let n = proc::end_uid(uid);
        self.shell = u32::MAX;
        serial::write_line(&format!("session: ended uid {} ({} process(es))", uid, n));
        let been = core::mem::take(&mut self.been);
        self.end_guests(uid, &been);
    }

    /// The session of `uid` is over: what others have running in it ends, if they have no session of their own.
    fn end_guests(&mut self, uid: u32, been: &[u32]) {
        for &u in been.iter().filter(|&&u| u != uid) {
            let here = self.shell != u32::MAX && (self.s.me.uid == u || self.been.contains(&u));
            if here || self.parked_shells.iter().any(|p| p.uid == u || p.been.contains(&u)) { continue; }
            let n = proc::end_uid(u);
            self.s.end_work_of(u);
            if n > 0 { serial::write_line(&format!("session: ended uid {} there too ({} process(es))", u, n)); }
        }
    }

    /// The session of `uid` in the background was ended (`Host::end_session`).
    pub(crate) fn background_over(&mut self, uid: u32) {
        self.s.end_work_of(uid);
        self.s.fs.lock(uid);
        self.s.keep_keys.retain(|u| *u != uid);
        if let Some(i) = self.parked_shells.iter().position(|p| p.uid == uid) { let p = self.parked_shells.remove(i); self.end_guests(uid, &p.been); }
    }

    /// The microphone records the person who asked for it, and not who comes after them.
    fn end_recording(&mut self) {
        if let Some(r) = self.s.host.rec.as_mut() { r.cut(); host::recording_pump(self); }
    }

    /// The signed-in person changed: nobody may answer for the previous user.
    fn drop_prompts(&mut self) {
        while !self.elev.is_empty() { self.refuse_elevation("the signed-in person changed"); }
        if let Some(first) = self.pending.pop_front() {
            self.refused.extend(self.pending.iter().map(|p| (p.req.pid, p.perm.0)));
            self.refused.push((first.req.pid, first.perm.0));
            self.replay_pending(first.req);
        }
    }
}
