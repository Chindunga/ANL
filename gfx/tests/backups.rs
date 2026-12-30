//! Settings > Backups while a backup or a restore goes on: the desktop says how far it is and how it ended, asks for no
//! second one, and shows what was restored.
mod common;
use aurora_gfx::provider::{Found, Item, Provider, Run};
use aurora_gfx::{sysui, App, Desktop, Event, Key};

/// A backup service whose work ends after some questions about it.
#[derive(Default)]
struct Service { asked: Vec<String>, left: usize, at_once: bool, ended: &'static str }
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
            "" => vec!["Backups to vault".into()],
            "list" => vec!["1  2026-12-20 10:00  12  3 MiB".into(), "2  2026-12-21 10:00  14  3 MiB".into()],
            a if a.starts_with("work") => if self.left > 0 { self.left -= 1; vec![format!("{} 14", 14 - self.left)] } else { vec!["ended".into(), self.ended.into()] },
            _ if self.at_once => vec![self.ended.into()],
            _ => vec!["started".into()],
        }
    }
}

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
    let (now, restore) = sysui::backup_buttons(part(d).w);
    let r = part(d);
    press(d, p, r, if second { restore } else { now });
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
