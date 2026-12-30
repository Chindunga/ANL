//! Settings > Backups while a backup or a restore goes on: the desktop says how far it is and how it ended, asks for no
//! second one, and shows what was restored. And how they are turned on, changed and turned off there.
mod common;
use aurora_gfx::provider::{style, BackupDisk, Backups, Found, Health, Item, Provider, Run, Vol};
use aurora_gfx::{backups, sysui, App, Desktop, Event, Key};

/// A backup service whose work ends after some questions about it.
#[derive(Default)]
struct Service { asked: Vec<String>, left: usize, at_once: bool, ended: &'static str, off: bool, vols: Vec<Vol>, disks: Vec<BackupDisk>, pass: String, no: &'static str }
impl Provider for Service {
    fn user_name(&self) -> String { "alice".into() }
    fn is_admin(&self) -> bool { true }
    fn home(&self) -> String { "/home/alice".into() }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, _: &str) -> Result<Vec<Item>, String> { Ok(Vec::new()) }
    fn read_text(&mut self, _: &str) -> Result<String, String> { Err("no".into()) }
    fn is_dir(&mut self, _: &str) -> Option<bool> { Some(true) }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, _: &str) -> Run { Run::default() }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
    fn backup(&mut self, a: &str) -> Vec<String> {
        self.asked.push(a.into());
        match a {
            "list" => vec!["1  2026-12-20 10:00  12  3 MiB".into(), "2  2026-12-21 10:00  14  3 MiB".into()],
            a if a.starts_with("work") => if self.left > 0 { self.left -= 1; vec![format!("{} 14", 14 - self.left)] } else { vec!["ended".into(), self.ended.into()] },
            _ if !self.no.is_empty() => vec![format!("{}backup: {}", style::ERR, self.no)],
            "off" => { self.off = true; vec!["backups are off".into()] }
            a if a.starts_with("every") => vec!["ok".into()],
            _ if self.at_once => vec![self.ended.into()],
            _ => vec!["started".into()],
        }
    }
    fn backup_state(&mut self) -> Backups {
        if self.off { return Backups { disks: self.disks.clone(), ..Backups::default() }; }
        Backups { on: true, disk: "Vault".into(), open: true, every: 60, last: "2026-12-21 10:00".into(), ..Backups::default() }
    }
    fn backup_on(&mut self, disk: &str, pass: &str) -> Vec<String> {
        self.asked.push(format!("on {disk}"));
        if !self.no.is_empty() { return vec![format!("{}backup: {}", style::ERR, self.no)]; }
        (self.off, self.pass) = (false, pass.into());
        vec!["started".into()]
    }
    fn volumes(&mut self) -> Vec<Vol> { self.vols.clone() }
    fn health(&mut self) -> Vec<Health> {
        ["Network", "Storage", "Updates", "Backup"].map(|a| Health { area: a.into(), level: 1, state: "so".into(), fix: "do".into() }).into()
    }
}
fn vol(n: &str) -> Vol { Vol { name: n.into(), path: format!("/media/{n}"), fs: "exFAT".into(), read_only: false, shared: true } }
fn disk(at: &str, has: bool) -> BackupDisk { BackupDisk { at: at.into(), name: at.to_uppercase(), fs: "exFAT".into(), free: "3 GiB".into(), has } }

fn desktop(p: &mut Service) -> Desktop {
    let mut d = Desktop::new(1280, 800, common::fonts(), p, Vec::new(), "08:30".into());
    d.tick(1000, p);
    d.ensure_open(App::Settings, p);
    page(&mut d, p, 5);
    d
}
fn window(d: &Desktop) -> aurora_gfx::desktop::Rect { d.wins.iter().find(|w| w.app == App::Settings).unwrap().r }
/// What is on the page counts from the page.
fn part(d: &Desktop) -> aurora_gfx::desktop::Rect { sysui::settings_page(window(d)) }
fn press(d: &mut Desktop, p: &mut Service, r: aurora_gfx::desktop::Rect, b: aurora_gfx::desktop::Rect) {
    d.handle(Event::Pointer { x: (r.x + b.x + b.w * 0.5) as i32, y: (r.y + b.y + b.h * 0.5) as i32 }, p);
    d.handle(Event::Button(true), p);
    d.handle(Event::Button(false), p);
}
fn page(d: &mut Desktop, p: &mut Service, i: usize) { let r = window(d); press(d, p, r, sysui::settings_tab(r.w, i)); assert_eq!(d.settings.page, i); }
fn click(d: &mut Desktop, p: &mut Service, second: bool) {
    let r = part(d);
    press(d, p, r, backups::buttons(r.w)[second as usize]);
}
fn count(p: &Service, what: &str) -> usize { p.asked.iter().filter(|a| a.starts_with(what)).count() }

#[test]
fn a_backup_goes_on_beside_the_desktop() {
    let mut p = Service { left: 3, ended: "backup 2026-12-22 10:00: 14 files (2 new, 12 unchanged), 1 KiB written", ..Service::default() };
    let mut d = desktop(&mut p);
    click(&mut d, &mut p, false);
    assert!(d.settings.backups.work.is_some() && d.settings.backups.msg_ok && d.next_wake() <= 1500, "{}", d.settings.backups.msg);
    click(&mut d, &mut p, false);
    click(&mut d, &mut p, true);
    assert_eq!((count(&p, "now"), count(&p, "restore")), (1, 0), "asked twice");
    d.tick(1500, &mut p);
    assert_eq!(d.settings.backups.msg, "Backing up: 12 of 14 files so far");
    // Not asked more often than needed, and the page can be left and come back to.
    d.tick(1520, &mut p);
    page(&mut d, &mut p, 0);
    page(&mut d, &mut p, 5);
    assert_eq!((count(&p, "work"), d.settings.backups.msg.as_str()), (1, "Backing up: 12 of 14 files so far"));
    for t in [2000, 2500, 3000, 3500] { d.tick(t, &mut p); }
    assert!(d.settings.backups.msg.contains("14 files (2 new") && d.settings.backups.msg_ok && d.settings.backups.work.is_none());
    assert_eq!((count(&p, "work"), d.trace.iter().filter(|l| *l == "backups: back up now: done").count()), (4, 1));
    // One that fails says why; one that is done at once needs no questions.
    p.ended = "backup failed: the backup disk was taken out";
    p.asked.clear();
    p.at_once = true;
    click(&mut d, &mut p, false);
    assert!(!d.settings.backups.msg_ok && d.settings.backups.msg.contains("taken out") && count(&p, "work") == 0 && d.trace.iter().any(|l| l == "backups: back up now: failed"));
}

#[test]
fn what_was_restored_is_shown() {
    let done = "14 file(s) from snapshot 2 (2026-12-21 10:00) restored to /home/alice-restored-2";
    for (at_once, away) in [(true, false), (false, false), (false, true)] {
        let mut p = Service { left: 1, ended: done, at_once, ..Service::default() };
        let mut d = desktop(&mut p);
        click(&mut d, &mut p, true);
        let asked = p.asked.iter().find(|a| a.starts_with("restore")).unwrap().clone();
        assert!(asked.starts_with("restore /home/alice 2 to /home/alice"), "{asked}");
        // Whoever has gone on to something else is not interrupted.
        if away { d.handle(Event::Key(Key::TaskManager), &mut p); }
        for t in [1500, 2000, 2500] { d.tick(t, &mut p); }
        assert!(d.trace.iter().any(|l| l == "backups: restore home from snapshot 2: done") && d.settings.backups.msg_ok, "{:?}", d.trace);
        assert_eq!(d.focused(), Some(if away { App::TaskManager } else { App::Files }));
    }
}

fn keys(d: &mut Desktop, p: &mut Service, t: &str) { for c in t.chars() { d.handle(Event::Key(Key::Char(c)), p); } }
fn key(d: &mut Desktop, p: &mut Service, k: Key) { d.handle(Event::Key(k), p); }

#[test]
fn they_are_turned_on_with_a_new_passphrase() {
    let mut p = Service { off: true, left: 1, ended: "backup 2026-12-22 10:00: 14 files (14 new, 0 unchanged), 1 MiB written", disks: vec![disk("new", false), disk("old", true)], ..Service::default() };
    let mut d = desktop(&mut p);
    let r = part(&d);
    // The one that has backups is chosen first. The other has none yet: its passphrase is typed twice.
    assert_eq!(d.settings.backups.disk, 1);
    press(&mut d, &mut p, r, backups::disk_rect(r.w, 0));
    let [one, two, go] = backups::form(r.w, r.h, 2, true);
    press(&mut d, &mut p, r, one);
    keys(&mut d, &mut p, "correct horse");
    press(&mut d, &mut p, r, go);
    assert_eq!(count(&p, "on"), 0, "one of the two is missing");
    key(&mut d, &mut p, Key::Enter);
    press(&mut d, &mut p, r, two);
    keys(&mut d, &mut p, "correct horsf");
    key(&mut d, &mut p, Key::Enter);
    assert_eq!(count(&p, "on"), 0, "they are not the same");
    key(&mut d, &mut p, Key::Backspace);
    keys(&mut d, &mut p, "e");
    press(&mut d, &mut p, r, go);
    let b = &d.settings.backups;
    assert_eq!((p.asked.iter().filter(|a| *a == "on new").count(), p.pass.as_str()), (1, "correct horse"));
    assert!(b.now.on && b.work.is_some() && b.pass.is_empty() && b.again.is_empty() && b.msg_ok, "{}", b.msg);
    for t in [1500, 2000, 2500] { d.tick(t, &mut p); }
    assert!(d.settings.backups.msg.contains("14 new") && d.settings.backups.snaps.len() == 2);
    // Nothing about it says what was typed, nor how long it is.
    assert!(d.trace.iter().any(|l| l == "backups: turned on: done") && d.trace.iter().all(|l| !l.contains("horse") && !l.contains("13")), "{:?}", d.trace);
}

#[test]
fn a_disk_with_backups_asks_for_theirs_and_what_was_typed_does_not_stay() {
    let mut p = Service { off: true, no: "that disk already holds this machine's backups under another passphrase", disks: vec![disk("old", true)], ..Service::default() };
    let mut d = desktop(&mut p);
    let r = part(&d);
    let typed = |d: &Desktop| d.settings.backups.pass.len() + d.settings.backups.again.len();
    // With the keyboard alone: from the list to the passphrase, and there Enter is enough.
    key(&mut d, &mut p, Key::Enter);
    keys(&mut d, &mut p, "correct horse");
    key(&mut d, &mut p, Key::Enter);
    assert!(count(&p, "on old") == 1 && !d.settings.backups.msg_ok && d.settings.backups.msg.starts_with("that disk already") && typed(&d) == 0, "{}", d.settings.backups.msg);
    // That is said right below the field, until the next letter.
    let below = |d: &Desktop| { let (f, m) = (d.settings.backups.form(r.w, r.h)[0], backups::msg_rect(&d.settings.backups, true, r.w, r.h)); m.y - f.y - f.h };
    assert!((0.0..8.0).contains(&below(&d)));
    // It can be typed again at once. Escape empties the field first; the window stays.
    keys(&mut d, &mut p, "wrong one");
    assert!(typed(&d) == 9 && d.settings.backups.msg.is_empty());
    key(&mut d, &mut p, Key::Escape);
    assert!(typed(&d) == 0 && d.settings.page == backups::PAGE && d.focused() == Some(App::Settings));
    // Another page, another disk, the lock and closing the window: nothing is kept.
    let field = backups::form(r.w, r.h, 1, false)[0];
    for leave in 0..4 {
        press(&mut d, &mut p, r, field);
        keys(&mut d, &mut p, "correct horse");
        assert_eq!(typed(&d), 13, "{leave}");
        match leave {
            0 => { page(&mut d, &mut p, 0); }
            1 => {
                p.disks = vec![disk("new", false), disk("other", false)];
                p.vols.push(vol("a"));
                d.tick(60_000, &mut p);
                p.disks = vec![disk("old", true)];
                p.vols.clear();
            }
            2 => { d.lock("away", &mut p); }
            _ => d.close(App::Settings),
        }
        assert_eq!(typed(&d), 0, "{leave}");
        if leave == 2 { d = desktop(&mut p); } else if leave < 2 { page(&mut d, &mut p, 0); page(&mut d, &mut p, 5); }
    }
}

#[test]
fn how_often_and_off_and_disks_that_come() {
    let mut p = Service { disks: vec![], ..Service::default() };
    let mut d = desktop(&mut p);
    let r = part(&d);
    press(&mut d, &mut p, r, backups::every_rect(r.w));
    assert!(count(&p, "every 180") == 1 && d.settings.backups.now.every == 180);
    // A row, and then off: only the second press in a row does it.
    let off = backups::buttons(r.w)[2];
    press(&mut d, &mut p, r, off);
    press(&mut d, &mut p, r, backups::row_rect(r.w, 1));
    assert!(d.settings.backups.sel == 1 && !d.settings.backups.off && d.settings.backups.msg.is_empty());
    press(&mut d, &mut p, r, off);
    assert!(count(&p, "off") == 0 && d.settings.backups.off && d.settings.backups.msg.contains("again"));
    press(&mut d, &mut p, r, off);
    let b = &d.settings.backups;
    assert!(count(&p, "off") == 1 && !b.now.on && b.now.disks.is_empty() && b.msg.is_empty(), "{}", b.msg);
    // A disk that is plugged in shows by itself, and what was typed for it stays when another one comes.
    p.disks.push(disk("old", true));
    p.vols.push(vol("b"));
    d.tick(5000, &mut p);
    assert_eq!(d.settings.backups.now.disks.len(), 1);
    press(&mut d, &mut p, r, backups::form(r.w, r.h, 1, false)[0]);
    keys(&mut d, &mut p, "correct");
    p.disks.insert(0, disk("new", false));
    p.vols.push(vol("c"));
    d.tick(9000, &mut p);
    let b = &d.settings.backups;
    assert!(b.disk == 1 && b.pass.as_str() == "correct" && !b.twice());
    // On another page nothing is asked, and the desktop may sleep.
    page(&mut d, &mut p, 0);
    p.vols.clear();
    let before = d.trace.len();
    d.tick(20_000, &mut p);
    assert_eq!(d.trace.len(), before);
}

#[test]
fn rows_of_status_lead_to_where_something_can_be_done() {
    for (row, app, on) in [(0, App::Settings, 3), (1, App::Files, 3), (2, App::Software, 3), (3, App::Settings, backups::PAGE)] {
        let mut p = Service::default();
        let mut d = desktop(&mut p);
        page(&mut d, &mut p, 3);
        let r = part(&d);
        press(&mut d, &mut p, r, sysui::status_row_rect(r.w, row));
        assert_eq!((d.focused(), d.settings.page), (Some(app), on), "row {row}");
    }
}
