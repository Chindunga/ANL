//! A system for the tests of the desktop's windows.
use aurora_gfx::provider::{Answer, AppFace, BackupDisk, Backups, ElevateReq, FileDo, FileWork, Found, HardwareSnapshot, Health, Item, MediaInfo, PermGroup, PermRow, PkgRow, Person, Power, PrinterRow, PrinterSearch, PromptReq, Provider, Run, ServiceRow, TaskRow, UpdateNote, TaskSnapshot, Vol};

/// A system with something of everything. What the desktop asks of it is in `asked`.
#[derive(Default)]
pub struct Full { pub ran: usize, pub asked: Vec<String>, pub question: Option<PromptReq>, pub rights: Option<ElevateReq>, pub config: Vec<(String, String)>, pub work: u64 }

impl Full {
    fn ask(&mut self, what: impl Into<String>) -> Result<String, String> { let what = what.into(); self.asked.push(what.clone()); Ok(format!("done: {what}")) }
}

pub fn item(name: &str, folder: bool) -> Item { Item { name: name.into(), folder, public: false, size: 10, encrypted: true, system: false, changed: 0 } }

impl Provider for Full {
    fn user_name(&self) -> String { "alice".into() }
    fn is_admin(&self) -> bool { true }
    fn home(&self) -> String { "/home/alice".into() }
    fn prompt(&self) -> String { "$ ".into() }
    fn list(&mut self, path: &str) -> Result<Vec<Item>, String> { Ok(if path.ends_with("alice") { vec![item("Documents", true), item("Pictures", true), item("letter.txt", false), item("notes.md", false)] } else { vec![item("plan.txt", false)] }) }
    fn read_text(&mut self, p: &str) -> Result<String, String> { if p.ends_with(".txt") || p.ends_with(".md") { Ok("Dear Ada\nall is well\nyours".into()) } else { Err("no".into()) } }
    fn is_dir(&mut self, _: &str) -> Option<bool> { None }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, _: &str) -> Run { self.ran += 1; Run::default() }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { vec![("Version".into(), "0.11".into()), ("Memory".into(), "4 GiB".into())] }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
    fn accounts(&self) -> Vec<Person> { vec![Person { name: "alice".into(), admin: true }, Person { name: "bob".into(), admin: false }] }
    fn power(&mut self, a: Power) -> Result<(), String> { self.ask(format!("{a:?}")).map(|_| ()) }
    fn media_open(&mut self, _: &str) -> Result<MediaInfo, String> { Ok(MediaInfo { audio: "MP3".into(), output: "line out".into(), dur_ms: 5000, ..Default::default() }) }
    fn volumes(&mut self) -> Vec<Vol> { [("Aurora Disk", "/"), ("Stick", "/media/stick")].map(|(n, p)| Vol { name: n.into(), path: p.into(), fs: "AuraFS".into(), read_only: false, shared: false }).into() }
    fn perm_rows(&mut self) -> Vec<PermRow> {
        let row = |name: &str, group, locked| PermRow { icon: String::new(), name: name.into(), title: name.into(), group, note: "Everyone".into(), version: "1.0".into(), declared: 7, user: 1, allow: 2, deny: 0, running: 1, locked };
        vec![row("paint", PermGroup::Installed, false), row("Files", PermGroup::BuiltIn, true), row("netd", PermGroup::Process, true)]
    }
    fn app_face(&mut self, app: &str) -> Option<AppFace> {
        let icon = match app { "paint" => "#C02020 #801010; disc 50 50 30 #FFFFFF", "sketch" => "#2040C0 #102080; box 20 20 60 60 8 #FFFFFF80", "tunes" => "", _ => return None };
        Some(AppFace { name: app.into(), title: app.into(), icon: icon.into(), opens: Vec::new() })
    }
    fn start_app(&mut self, app: &str, _: &str) -> Result<(), String> { self.ask(format!("start {app}")).map(|_| ()) }
    fn set_user_perm(&mut self, a: &str, p: u16, on: bool) -> Result<(), String> { self.ask(format!("{a} {p} {on}")).map(|_| ()) }
    fn set_system_perm(&mut self, a: &str, p: u16, s: u8) -> Result<(), String> { self.ask(format!("everyone {a} {p} {s}")).map(|_| ()) }
    fn pkg_rows(&mut self) -> Vec<PkgRow> {
        let row = |name: &str, installed: Option<(String, bool)>, update| PkgRow { name: name.into(), title: name.into(), summary: format!("The {name} app"), version: "2.0".into(), perms: 3, installed, update, previous: if update { "0.9".into() } else { String::new() }, ..PkgRow::default() };
        let mut v = vec![row("paint", Some(("1.0".into(), true)), true), row("sketch", None, false), row("tunes", Some(("2.0".into(), false)), false),
            PkgRow { away: 70_000, coming: self.config.iter().any(|c| c.0 == "coming"), ..row("voice", None, false) }];
        // The system itself, once a test says how it stands.
        if let Some((_, how)) = self.config.iter().rev().find(|c| c.0 == "system") {
            v.push(PkgRow { title: "AuroraOS".into(), base: true, waits: how == "waits", previous: if how == "waits" { "0.9.0".into() } else { String::new() }, ..row("system", Some(("0.9.0".into(), true)), how == "newer") });
        }
        v
    }
    fn pkg_history(&mut self) -> Vec<String> { vec!["2026-12-22T05:30:00  alice  install  paint 1.0  ok".into(), "2026-12-23T05:30:00  alice  update  tunes 2.0  failed: no room".into()] }
    fn pkg_install(&mut self, n: &str, everyone: bool) -> Result<String, String> { self.ask(format!("install {n} {everyone}")) }
    fn update_note(&mut self) -> Option<UpdateNote> {
        let asked = self.config.iter().any(|c| c.0 == "checked");
        let auto = self.config.iter().rev().find(|c| c.0 == "auto-update").map_or("off".into(), |c| c.1.clone());
        Some(UpdateNote { server: "updates.example".into(), state: if asked { "asking for the list" } else { "asked 5 min ago" }.into(), trouble: false, auto })
    }
    fn updates_check(&mut self) -> Result<(), String> { self.config.push(("checked".into(), String::new())); self.ask(String::from("check")).map(|_| ()) }
    fn pkg_remove(&mut self, n: &str) -> Result<String, String> { self.ask(format!("remove {n}")) }
    fn pkg_rollback(&mut self, n: &str) -> Result<String, String> { self.ask(format!("rollback {n}")) }
    fn wifi_networks(&mut self) -> Vec<String> { vec!["Home\t-40\t1\t1\t1".into(), "Cafe\t-60\t0\t0\t0".into()] }
    fn wifi_leave(&mut self) -> bool { self.ask("leave").is_ok() }
    fn wifi_known(&mut self) -> Vec<String> { vec!["Home\tWPA3-Personal".into(), "Cafe\topen".into()] }
    fn wifi_forget(&mut self, n: &str) -> Result<String, String> { self.ask(format!("forget {n}")) }
    fn wifi_status(&mut self) -> String { "Connected to Home".into() }
    fn config(&mut self) -> Vec<(String, String)> {
        let kept = |k: &str, was: &str| self.config.iter().rev().find(|c| c.0 == k).map_or(was.into(), |c| c.1.clone());
        vec![("hostname".into(), kept("hostname", "aurora")), ("locale".into(), "en-GB".into()), ("timezone".into(), kept("timezone", "Europe/Berlin")), ("now".into(), "1798219200".into()),
            ("discoverable".into(), kept("discoverable", "off")), ("found-as".into(), kept("found-as", "")), ("network-time".into(), kept("network-time", "off")),
            ("time-server".into(), "time.example".into()), ("clock-set".into(), kept("clock-set", "")), ("clock-trouble".into(), kept("clock-trouble", ""))]
    }
    fn config_set(&mut self, k: &str, v: &str) -> Result<String, String> { self.config.push((k.into(), v.into())); self.ask(format!("set {k} {v}")) }
    fn printers(&mut self) -> Vec<PrinterRow> {
        let can = "copies=99 sides=one-sided grey pages papers=iso_a4_210x297mm,na_letter_8.5x11in";
        let row = |n: &str, uri: &str| PrinterRow { name: n.into(), uri: uri.into(), heard: "Office, idle, accepting jobs, takes text/plain".into(), can: can.into(), ..Default::default() };
        vec![row("Office", "ipp://10.0.2.9/ipp/print"), PrinterRow { encrypted: true, shown: "0123456789abcdef".repeat(4), ..row("Vault", "ipps://10.0.2.10/ipp/print") }]
    }
    fn printers_found(&mut self) -> PrinterSearch {
        PrinterSearch { looking: false, made: true, found: vec![("Attic (2. floor)".into(), "Laser".into(), "ipp://attic.local/ipp/print".into()), ("Office".into(), String::new(), "ipp://10.0.2.9/ipp/print".into())] }
    }
    fn printer_do(&mut self, w: &str) -> Result<String, String> { self.ask(w.to_string()) }
    fn health(&mut self) -> Vec<Health> { vec![Health { area: "Network".into(), level: 0, state: "Connected".into(), fix: String::new() }, Health { area: "Storage".into(), level: 1, state: "Nearly full".into(), fix: "Delete something".into() }] }
    fn backup(&mut self, a: &str) -> Vec<String> {
        match a {
            "list" => vec!["1  2026-12-20 10:00  12  3 MiB".into(), "2  2026-12-21 10:00  14  3 MiB".into()],
            a => vec![self.ask(a).unwrap_or_default()],
        }
    }
    fn backup_state(&mut self) -> Backups {
        let off = self.config.iter().any(|c| c.0 == "backups-off");
        let disk = |at: &str, has| BackupDisk { at: at.into(), name: at.into(), fs: "exFAT".into(), free: "3 GiB".into(), has };
        if off { return Backups { disks: vec![disk("stick", false), disk("vault", true)], ..Backups::default() }; }
        Backups { on: true, disk: "Stick".into(), open: true, every: 60, last: "2026-12-21 10:00".into(), ..Backups::default() }
    }
    fn task_snapshot(&mut self) -> TaskSnapshot {
        let row = |pid, can_end| TaskRow { pid, name: format!("prog{pid}"), owner: "alice".into(), state: "ready", cpu_ms: 5, pages: 9, files: 0, net: 0, can_end };
        TaskSnapshot { processes: (0..30).map(|i| row(i + 1, i > 0)).collect(), hardware: Some(HardwareSnapshot::default()), ..TaskSnapshot::default() }
    }
    fn file_do(&mut self, what: FileDo, path: &str, to: &str) -> Result<bool, String> {
        self.ask(format!("{what:?} {path} {to}"))?;
        if path.ends_with("Pictures") && what == FileDo::Move { return Err("access denied".into()); }
        if what != FileDo::Folder { self.work = 4; }
        Ok(what != FileDo::Folder)
    }
    fn file_work(&mut self) -> Result<Option<FileWork>, String> {
        self.work = self.work.saturating_sub(1);
        Ok((self.work > 0).then(|| FileWork { files: 4 - self.work as usize, bytes: (4 - self.work) << 20, of: (self.work % 2) << 22, at: "x".into() }))
    }
    fn file_stop(&mut self) { self.work = 0; self.asked.push("stop".into()); }
    fn task_end(&mut self, pid: u32) -> Result<(), String> { self.ask(format!("end {pid}")).map(|_| ()) }
    fn services(&mut self) -> Vec<ServiceRow> { ["netd", "logd"].map(|n| ServiceRow { name: n.into(), state: "running".into(), note: "(pid 9)".into(), own: false }).into() }
    fn service_control(&mut self, v: &str, n: &str, _: bool) -> Result<String, String> { self.ask(format!("{v} {n}")) }
    fn service_detail(&mut self, _: &str, _: bool) -> Vec<String> { (0..60).map(|i| format!("line {i}")).collect() }
    fn pending_prompt(&mut self) -> Option<PromptReq> { self.question.clone() }
    fn answer_prompt(&mut self, a: Answer) { self.question = None; self.asked.push(format!("{a:?}")); }
    fn pending_elevation(&mut self) -> Option<ElevateReq> { self.rights.clone() }
    fn answer_elevation(&mut self, pin: Option<&str>) -> Result<(), String> { if pin == Some("1111") { self.rights = None; Ok(()) } else { Err("wrong PIN".into()) } }
}
