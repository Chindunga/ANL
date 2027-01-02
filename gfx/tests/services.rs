//! The Task Manager's Services tab as a person uses it, by keys and by clicks: what it asks of the system, and that
//! nothing is stopped or restarted without a second yes.
use aurora_gfx::provider::{Found, Item, Provider, Run, ServiceRow};
use aurora_gfx::{App, Desktop, Event, Fonts, Key};

/// Answers with one service of the system and one of the person's own, both named `sync`, and notes what was asked.
#[derive(Default)]
struct System { admin: bool, asked: Vec<String>, stopped: bool }
impl Provider for System {
    fn user_name(&self) -> String { "alice".into() }
    fn is_admin(&self) -> bool { self.admin }
    fn home(&self) -> String { "/home/alice".into() }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, _: &str) -> Result<Vec<Item>, String> { Ok(Vec::new()) }
    fn read_text(&mut self, _: &str) -> Result<String, String> { Err("no".into()) }
    fn is_dir(&mut self, _: &str) -> Option<bool> { None }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, _: &str) -> Run { Run::default() }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
    fn task_snapshot(&mut self) -> aurora_gfx::provider::TaskSnapshot {
        use aurora_gfx::provider::{SurfaceUsage, TaskRow, TaskSnapshot};
        let row = TaskRow {
            pid: 17, name: "Canvas".into(), owner: "alice".into(), state: "Ready",
            cpu_ms: 20, pages: 1024, files: 0, net: 0, can_end: false,
            surfaces: SurfaceUsage { buffers: 1024 * 768 * 4, commits: 8, copied: 1 << 24 },
        };
        TaskSnapshot { processes: vec![row], ..Default::default() }
    }
    fn services(&mut self) -> Vec<ServiceRow> {
        let own = ServiceRow { name: "sync".into(), state: if self.stopped { "stopped" } else { "running" }.into(), note: "(pid 90)".into(), own: true };
        vec![own.clone(), ServiceRow { state: "running".into(), own: false, ..own }]
    }
    fn service_control(&mut self, verb: &str, name: &str, own: bool) -> Result<String, String> {
        self.asked.push(format!("{verb} {name} {own}"));
        if own { self.stopped = verb == "stop"; }
        Ok("asked".into())
    }
    fn service_detail(&mut self, name: &str, own: bool) -> Vec<String> { (0..60).map(|i| format!("unit {name} {own} line {i}")).collect() }
}

fn desktop(p: &mut System) -> Desktop {
    let fonts = Fonts::new(include_bytes!("../../assets/fonts/Inter-Regular-sub.ttf"), include_bytes!("../../assets/fonts/Inter-SemiBold-sub.ttf"),
        include_bytes!("../../assets/fonts/JetBrainsMono-Regular-sub.ttf"));
    let mut d = Desktop::new(1280, 800, fonts, p, Vec::new(), "08:30".into());
    d.handle(Event::Key(Key::TaskManager), p);
    for _ in 0..3 { d.handle(Event::Key(Key::SwitchTab(false)), p); }
    assert_eq!(d.trace.last().map(String::as_str), Some("tasks: services (2 listed)"));
    d
}

#[test]
fn a_person_controls_their_own_services_and_the_admin_all() {
    let mut p = System::default();
    let mut d = desktop(&mut p);
    let key = |d: &mut Desktop, p: &mut System, k: Key| { d.handle(Event::Key(k), p); d.render(); };
    // Their own, the first: stopped only when asked twice, started at once.
    key(&mut d, &mut p, Key::Down);
    key(&mut d, &mut p, Key::Char('s'));
    assert!(p.asked.is_empty(), "stopped without a second yes");
    key(&mut d, &mut p, Key::Escape);
    key(&mut d, &mut p, Key::Char('s'));
    assert!(p.asked.is_empty(), "Escape did not take the first yes back");
    key(&mut d, &mut p, Key::Enter);
    assert!(p.asked.is_empty(), "a yes to stopping counted for restarting");
    key(&mut d, &mut p, Key::Enter);
    key(&mut d, &mut p, Key::Char('s'));
    key(&mut d, &mut p, Key::Char('s'));
    assert_eq!(p.asked, ["restart sync true", "stop sync true"]);
    d.tick(5000, &mut p);
    key(&mut d, &mut p, Key::Char('s'));
    assert_eq!(p.asked.pop().as_deref(), Some("start sync true"));
    // The system's of the same name is not theirs, but may be looked at.
    p.asked.clear();
    key(&mut d, &mut p, Key::Down);
    for k in [Key::Char('s'), Key::Char('s'), Key::Enter, Key::Enter] { key(&mut d, &mut p, k); }
    assert!(p.asked.is_empty(), "{:?}", p.asked);
    key(&mut d, &mut p, Key::Char(' '));
    assert_eq!(d.trace.last().map(String::as_str), Some("tasks: details of sync (60 lines)"));
    // The admin may stop it.
    p.admin = true;
    d.tick(10_000, &mut p);
    key(&mut d, &mut p, Key::Char('s'));
    key(&mut d, &mut p, Key::Char('s'));
    assert_eq!(p.asked, ["stop sync false"]);
}

#[test]
fn details_scroll_and_the_buttons_do_what_they_say() {
    let mut p = System { admin: true, ..System::default() };
    let mut d = desktop(&mut p);
    d.render();
    let w = d.wins.iter().find(|w| w.app == App::TaskManager).unwrap().r;
    let l = aurora_gfx::task_manager::Layout::new(w.w, w.h, true);
    let click = |d: &mut Desktop, p: &mut System, r: aurora_gfx::desktop::Rect| {
        d.handle(Event::Pointer { x: (w.x + r.x + r.w * 0.5) as i32, y: (w.y + r.y + r.h * 0.5) as i32 }, p);
        d.handle(Event::Button(true), p);
        d.handle(Event::Button(false), p);
        d.render();
    };
    click(&mut d, &mut p, l.action(2));
    assert!(!d.trace.iter().any(|t| t.starts_with("tasks: details")), "details of nothing");
    click(&mut d, &mut p, l.row(1));
    click(&mut d, &mut p, l.action(2));
    assert_eq!(d.trace.last().map(String::as_str), Some("tasks: details of sync (60 lines)"));
    let list = d.back().px.clone();
    d.handle(Event::Wheel(2), &mut p); d.render();
    assert!(d.back().px != list, "the wheel does not scroll the details");
    d.handle(Event::Key(Key::Home), &mut p); d.render();
    assert!(d.back().px == list, "Home does not go back to the first line");
    // The rows under the details are not there to be clicked, and the buttons still are.
    click(&mut d, &mut p, l.row(0));
    click(&mut d, &mut p, l.action(1));
    click(&mut d, &mut p, l.action(1));
    click(&mut d, &mut p, l.action(0));
    click(&mut d, &mut p, l.action(0));
    assert_eq!(p.asked, ["stop sync false", "restart sync false"]);
    click(&mut d, &mut p, l.action(2));
    assert_eq!(d.trace.last().map(String::as_str), Some("tasks: back to the services"));
}

#[test]
fn gpu_monitor_opens_by_pointer_and_key_and_returns_to_overview() {
    let mut p = System::default();
    let mut d = desktop(&mut p);
    for _ in 0..3 { d.handle(Event::Key(Key::SwitchTab(false)), &mut p); }
    d.render();
    assert_eq!(d.trace.iter().rev().find(|line| line.starts_with("tasks: ")).map(String::as_str), Some("tasks: performance"));
    let w = d.wins.iter().find(|w| w.app == App::TaskManager).unwrap().r;
    let tile = aurora_gfx::task_manager::Layout::new(w.w, w.h, false).tile(4);
    d.handle(Event::Pointer { x: (w.x + tile.x + tile.w/2.0) as i32,
        y: (w.y + tile.y + tile.h/2.0) as i32 }, &mut p);
    d.handle(Event::Button(true), &mut p);
    d.handle(Event::Button(false), &mut p);
    d.render();
    assert_eq!(d.trace.iter().rev().find(|line| line.starts_with("tasks: ")).map(String::as_str), Some("tasks: gpu monitor"));
    let detail = d.back().px.clone();
    d.handle(Event::Key(Key::Escape), &mut p);
    d.render();
    assert_eq!(d.trace.iter().rev().find(|line| line.starts_with("tasks: ")).map(String::as_str), Some("tasks: performance"));
    assert!(d.back().px != detail);
    d.handle(Event::Key(Key::Char('g')), &mut p);
    d.render();
    assert_eq!(d.trace.iter().rev().find(|line| line.starts_with("tasks: ")).map(String::as_str), Some("tasks: gpu monitor"));
    assert!(d.back().px == detail);
    assert!(p.asked.is_empty());
}

#[test]
fn process_graphics_toggle_returns_without_process_actions() {
    let mut p = System::default();
    let mut d = desktop(&mut p);
    for _ in 0..2 { d.handle(Event::Key(Key::SwitchTab(false)), &mut p); }
    d.render();
    let standard = d.back().px.clone();
    d.handle(Event::Key(Key::Char('g')), &mut p);
    d.render();
    assert!(d.back().px != standard);
    d.handle(Event::Key(Key::Escape), &mut p);
    d.render();
    assert!(d.back().px == standard);
    assert!(p.asked.is_empty());
}
