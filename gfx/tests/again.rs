//! Windows open again at the next sign-in (`wins reopen on`): where they were, over and under each other as before, with what
//! they showed; programs one after another, under what the person uses meanwhile.
mod common;
use aurora_gfx::desktop::FAILED;
use aurora_gfx::provider::{Effect, Found, Item, Provider, Run};
use aurora_gfx::theme::TITLE_H;
use aurora_gfx::{App, Desktop, Event, Key};
use std::collections::BTreeMap;

/// A home with some files, and what was asked of it.
#[derive(Default)]
struct Home { who: &'static str, files: BTreeMap<String, String>, started: Vec<(String, String)>, writes: usize, absent: Vec<&'static str>, out: usize }
impl Home {
    fn new() -> Home {
        let mut h = Home { who: "alice", ..Default::default() };
        for f in ["letter.txt", "plan.md", "Documents/a b.txt"] { h.files.insert(format!("/home/alice/{f}"), "words".into()); }
        h
    }
    fn at(&self, f: &str) -> String { format!("/home/{}/{f}", self.who) }
    fn list(&self) -> Option<&String> { self.files.get(&self.at(".aura-windows")) }
}
impl Provider for Home {
    fn user_name(&self) -> String { self.who.into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { format!("/home/{}", self.who) }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, path: &str) -> Result<Vec<Item>, String> { if path == self.home() || path.ends_with("/Documents") { Ok(Vec::new()) } else { Err("no such folder".into()) } }
    fn read_text(&mut self, p: &str) -> Result<String, String> { self.files.get(p).cloned().ok_or("no such file".into()) }
    fn is_dir(&mut self, p: &str) -> Option<bool> { self.files.contains_key(p).then_some(false) }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, _: &str) -> Run { Run::default() }
    fn sign_out(&mut self) -> Result<(), String> { self.out += 1; Ok(()) }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
    fn keep(&mut self, k: &str, v: &str) -> Result<(), String> { let p = self.at(".aura-prefs"); let t = self.files.entry(p).or_default(); t.push_str(&format!("{k} {v}\n")); Ok(()) }
    fn keep_windows(&mut self, list: &str) -> Result<(), String> {
        self.writes += 1;
        let p = self.at(".aura-windows");
        if list.is_empty() { self.files.remove(&p); } else { self.files.insert(p, list.into()); }
        Ok(())
    }
    fn start_app(&mut self, app: &str, file: &str) -> Result<(), String> {
        self.started.push((app.into(), file.into()));
        if self.absent.contains(&app) { Err("no such program".into()) } else { Ok(()) }
    }
}

struct T { d: Desktop, h: Home, now: u64 }
impl T {
    /// The machine starts, and the person signs in.
    fn start(h: Home) -> T { T::start_on(h, 1280, 800) }
    fn start_on(mut h: Home, w: usize, hi: usize) -> T {
        let mut d = Desktop::new(w, hi, common::fonts(), &mut h, Vec::new(), "08:30".into());
        d.set_verify(true);
        d.resume(&mut h, 1_000, true);
        let mut t = T { d, h, now: 1_000 };
        t.show();
        t
    }
    fn show(&mut self) {
        self.d.render();
        self.d.take_damage();
        let bad: Vec<&String> = self.d.trace.iter().filter(|t| t.contains("changed outside") || t.contains("differ from a full composition")).collect();
        assert!(bad.is_empty(), "{bad:?}");
    }
    /// Time goes by, with the ticks the desktop asked for.
    fn wait(&mut self, ms: u64) {
        let end = self.now + ms;
        for _ in 0..1000 {
            let at = self.d.next_wake().max(self.now);
            if at > end { break; }
            self.now = at;
            self.d.tick(at, &mut self.h);
            self.show();
            if self.d.next_wake() <= self.now { self.now += 1; }
        }
        self.now = end;
        self.d.tick(end, &mut self.h);
        self.show();
    }
    fn ev(&mut self, e: Event) { self.d.handle(e, &mut self.h); self.show(); }
    fn reopen(&mut self, on: bool) { let v = if on { "on" } else { "off" }; self.h.keep("reopen", v).unwrap(); self.d.shell_effects(vec![Effect::Look("reopen".into(), v.into())], &mut self.h); }
    /// The program that was started last opens its window, which can have other sizes, and says what is in it.
    fn opens(&mut self, id: u32, prog: &str, doc: &str) {
        self.d.surface_from(prog, id, 400, 300, prog).expect("a window");
        assert_eq!(self.d.surface_limits(id, (200, 100), (1024, 1024)), "ok");
        assert_eq!(self.d.surface_document(id, doc), "ok");
        self.answers(id);
        self.show();
    }
    /// It takes the size it is asked for.
    fn answers(&mut self, id: u32) {
        let asked = std::mem::take(&mut self.d.surface_events).into_iter().filter(|e| e.0 == id && e.1 == aurora_gfx::sysabi::SURF_EV_SIZE).next_back();
        if let Some((_, _, s, _)) = asked { self.d.surface_resize(id, (s & 0xFFFF) as usize, (s >> 16) as usize).expect("the size"); self.answers(id); }
    }
    /// The windows from below: whose, where, whether they show.
    fn windows(&self) -> Vec<(String, i32, i32, i32, i32, bool)> {
        self.d.wins.iter().map(|w| {
            let name = match w.app { App::Client(_) => String::from("program"), a => a.name().into() };
            (name, w.r.x as i32, w.r.y as i32, w.r.w as i32, w.r.h as i32, !w.min)
        }).collect()
    }
    fn put(&mut self, a: App, x: f32, y: f32) { let w = self.d.wins.iter_mut().find(|w| w.app == a).unwrap(); (w.r.x, w.r.y) = (x, y); let dark = self.d.dark; self.d.set_theme(dark); }
    /// Off and on again.
    fn restart(self) -> T { T::start(self.h) }
}

/// `become`: somebody else is at the desktop and has none of the program windows of the one before, nor do the programs hear of
/// them. They are back with their person, where they were.
#[test]
fn somebody_else_takes_over() {
    let become_ = |t: &mut T, who: &'static str| { t.h.who = who; t.d.shell_effects(vec![Effect::UserChanged], &mut t.h); t.show(); };
    let programs = |t: &T| t.windows().into_iter().filter(|w| w.0 == "program").collect::<Vec<_>>();
    use aurora_gfx::sysabi::{SURF_EV_CLOSED, SURF_EV_FOCUS, SURF_EV_KEY};
    let mut t = T::start(Home::new());
    t.opens(7, "text-editor", "/home/alice/plan.md");
    t.opens(8, "clocks", "");
    let was = programs(&t);
    assert_eq!(was.len(), 2);
    t.d.focus_events();
    t.d.surface_events.clear();
    become_(&mut t, "bob");
    assert!(programs(&t).is_empty() && t.d.surface_events == [(8, SURF_EV_FOCUS, 0, 0)], "{:?}", t.d.surface_events);
    t.d.surface_events.clear();
    for k in ["secret", "words"] { for c in k.chars() { t.ev(Event::Key(Key::Char(c))); } }
    assert!(!t.d.surface_events.iter().any(|e| e.1 == SURF_EV_KEY));
    assert!(!t.d.a11y_tree().lines().iter().any(|l| l.contains("clocks")), "nor does the reader know of them");
    // His own have numbers of their own.
    t.opens(9, "calculator", "");
    assert_eq!(programs(&t).len(), 1);
    // One of hers ends meanwhile.
    t.d.surface_gone(8);
    become_(&mut t, "alice");
    assert_eq!(programs(&t), was[..1]);
    assert!(!matches!(t.d.focused(), Some(App::Client(_))), "back, but not over the window that she types in");
    t.d.surface_events.clear();
    t.d.shell_effects(vec![Effect::SignOut], &mut t.h);
    let mut closed: Vec<u32> = t.d.surface_events.iter().filter(|e| e.1 == SURF_EV_CLOSED).map(|e| e.0).collect();
    closed.sort();
    assert_eq!(closed, [7, 9], "his too, which is set aside now");
}

/// Who signs out has the windows again next time, although the programs were told to close.
#[test]
fn after_signing_out() {
    let mut t = T::start(Home::new());
    t.reopen(true);
    t.opens(7, "text-editor", "/home/alice/plan.md");
    t.d.surface_events.clear();
    for _ in 0..2 { t.d.shell_effects(vec![Effect::SignOut], &mut t.h); }
    t.show();
    assert!(t.h.out == 1 && t.d.locked.is_some());
    assert!(t.d.surface_events.contains(&(7, aurora_gfx::sysabi::SURF_EV_CLOSED, 0, 0)));
    assert!(!t.windows().iter().any(|w| w.0 == "program"));
    t.wait(5_000);
    let mut t = t.restart();
    t.wait(10);
    assert_eq!(t.h.started, [("text-editor".to_string(), "/home/alice/plan.md".to_string())]);
}

#[test]
fn windows_are_as_they_were() {
    let mut t = T::start(Home::new());
    t.reopen(true);
    t.d.close(App::Terminal);
    t.d.open_file("/home/alice/letter.txt", &mut t.h);
    t.put(App::Notes, 60.0, 80.0);
    t.d.navigate("/home/alice/Documents", &mut t.h);
    t.put(App::Files, 300.0, 200.0);
    t.d.surface_from("text-editor", 7, 400, 300, "Editor").unwrap();
    assert_eq!(t.d.surface_document(7, "/home/alice/Documents/a b.txt"), "ok");
    assert_eq!(t.d.surface_limits(7, (200, 100), (1024, 1024)), "ok");
    // It fills the right half, and is under Files, which was used last.
    t.ev(Event::Key(Key::Place(aurora_gfx::desktop::Way::Right)));
    t.answers(7);
    t.d.ensure_open(App::Files, &mut t.h);
    let was = t.windows();
    assert_eq!(was.iter().map(|w| w.0.as_str()).collect::<Vec<_>>(), ["Notes", "program", "Files"]);
    t.wait(3_000);
    assert!(t.h.list().is_some(), "{:?}", t.d.trace);

    let mut t = t.restart();
    // The desktop's own are there at once, and the program is started with its file.
    assert_eq!(t.windows().iter().map(|w| w.0.as_str()).collect::<Vec<_>>(), ["Notes", "Files"]);
    assert_eq!((t.d.notes.path.as_str(), t.d.files.path.as_str()), ("/home/alice/letter.txt", "/home/alice/Documents"));
    t.wait(10);
    assert_eq!(t.h.started, [("text-editor".to_string(), "/home/alice/Documents/a b.txt".to_string())]);
    t.opens(3, "text-editor", "/home/alice/Documents/a b.txt");
    assert_eq!(t.windows(), was);
    // It goes back to where it was before it filled the half.
    for _ in 0..2 { t.ev(Event::Key(Key::CycleWindow(false))); }
    t.wait(2_000);
    assert_eq!(t.d.focused(), Some(App::Client(0)));
    t.ev(Event::Key(Key::Place(aurora_gfx::desktop::Way::Down)));
    t.answers(3);
    let w = t.d.wins.last().unwrap();
    assert_eq!((w.r.w, w.r.h), (400.0, 300.0 + TITLE_H));
}

#[test]
fn only_for_who_wants_it() {
    let mut t = T::start(Home::new());
    let first = t.windows();
    t.d.close(App::Terminal);
    t.wait(5_000);
    assert_eq!((t.h.writes, t.h.list()), (0, None));
    let mut t = t.restart();
    assert_eq!(t.windows(), first);
    // Wanted, and then no more: nothing is left that says what was open.
    t.reopen(true);
    t.d.close(App::Terminal);
    t.wait(3_000);
    assert!(t.h.list().unwrap().contains("own Files\t/home/alice\n") && !t.h.list().unwrap().contains("Terminal"));
    t.reopen(false);
    assert_eq!(t.h.list(), None);
    t.wait(5_000);
    assert_eq!(t.h.list(), None);
    assert_eq!(t.restart().windows(), first);
}

#[test]
fn nothing_open_is_nothing_open() {
    let mut t = T::start(Home::new());
    t.reopen(true);
    while let Some(a) = t.d.focused() { t.d.close(a); }
    t.wait(3_000);
    let t = t.restart();
    assert!(t.windows().is_empty(), "{:?}", t.windows());
}

#[test]
fn written_now_and_then_and_not_for_nothing() {
    let mut t = T::start(Home::new());
    t.reopen(true);
    t.wait(3_000);
    assert_eq!(t.h.writes, 1);
    t.wait(60_000);
    assert_eq!(t.h.writes, 1, "nothing changed");
    // Many changes at once are one.
    for x in 0..50 { t.put(App::Files, 200.0 + x as f32, 150.0); t.d.next_wake(); }
    t.wait(3_000);
    assert_eq!(t.h.writes, 2);
    // Moved and back where it was: the same list.
    t.put(App::Files, 0.0, 150.0);
    t.d.next_wake();
    t.put(App::Files, 249.0, 150.0);
    t.wait(3_000);
    assert_eq!(t.h.writes, 2);
    // Locked, and when the machine goes off: at once. What ends afterwards was still open.
    t.put(App::Files, 100.0, 150.0);
    t.d.lock("test", &mut t.h);
    assert_eq!(t.h.writes, 3);
    t.d.resume(&mut t.h, t.now, false);
    t.put(App::Files, 110.0, 150.0);
    t.d.leaving(&mut t.h);
    assert_eq!(t.h.writes, 4);
    t.d.close(App::Files);
    t.wait(5_000);
    assert_eq!(t.h.writes, 4);
    assert!(t.restart().windows().iter().any(|w| w.0 == "Files" && w.1 == 110));
}

#[test]
fn programs_come_one_after_another_under_what_is_used() {
    let mut t = T::start(Home::new());
    t.reopen(true);
    for (id, p) in [(5, "clocks"), (6, "calculator"), (7, "gone-app"), (8, "text-editor"), (9, "pictures")] { t.d.surface_from(p, id, 300, 200, p).unwrap(); t.wait(1); }
    t.d.surface_document(8, "/home/alice/plan.md");
    // Its file is deleted meanwhile.
    t.d.surface_document(9, "/home/alice/sea.jpg");
    // Without a package it can't be started by its name.
    t.d.surface_new(10, 200, 100, "tool").unwrap();
    t.wait(3_000);
    t.h.absent.push("gone-app");
    let mut t = t.restart();
    let names = |t: &T| t.h.started.iter().map(|s| s.0.clone()).collect::<Vec<_>>();
    t.wait(20);
    assert_eq!(names(&t), ["clocks"], "the next one waits for it");
    // The person goes on typing in the Terminal, which was under all of them.
    t.d.ensure_open(App::Terminal, &mut t.h);
    t.ev(Event::Key(Key::Char('l')));
    t.d.surface_from("clocks", 1, 300, 200, "Clock").unwrap();
    assert_eq!(t.d.focused(), Some(App::Terminal), "the keyboard stays where it is used");
    // Another window of some program is nobody's place.
    t.wait(20);
    t.d.surface_from("clocks", 2, 300, 200, "Clock").unwrap();
    assert_eq!(names(&t), ["clocks", "calculator"]);
    assert_eq!(t.h.writes, 1, "nothing is kept before all are back");
    // One that never comes is not waited for longer than ten seconds, nor one that can't be started.
    t.wait(10_100);
    assert_eq!(names(&t), ["clocks", "calculator", "gone-app", "text-editor"]);
    assert_eq!(t.h.started[3].1, "/home/alice/plan.md");
    t.d.surface_from("text-editor", 4, 300, 200, "plan.md").unwrap();
    t.wait(3_000);
    assert_eq!(names(&t).len(), 4, "a file that is gone is not looked for");
    assert_eq!(t.h.writes, 2);
}

#[test]
fn desktops_and_what_was_minimised() {
    let mut t = T::start(Home::new());
    t.reopen(true);
    t.ev(Event::Key(Key::Desk(aurora_gfx::desktop::desks::To::TakeNext)));
    let there = t.d.focused().unwrap();
    t.d.ensure_open(App::Settings, &mut t.h);
    t.ev(Event::Key(Key::Place(aurora_gfx::desktop::Way::Down)));
    t.wait(5_000);
    let kept = t.h.list().unwrap().clone();
    let was = t.windows();
    let mut t = t.restart();
    assert_eq!((t.d.desk(), t.d.focused()), (1, Some(there)));
    assert_eq!(t.windows(), was);
    t.wait(5_000);
    assert_eq!(t.h.list(), Some(&kept));
    // On the first desktop, the other one is as it was too.
    t.ev(Event::Key(Key::Desk(aurora_gfx::desktop::desks::To::Before)));
    assert!(t.d.focused().is_some_and(|a| a != there));
}

#[test]
fn a_smaller_screen_shows_them_all() {
    let mut t = T::start_on(Home::new(), 1920, 1080);
    t.reopen(true);
    t.put(App::Files, 1700.0, 1000.0);
    t.put(App::Terminal, -580.0, 40.0);
    t.wait(3_000);
    let t = T::start_on(t.h, 1024, 768);
    for (name, x, y, w, _, _) in t.windows() { assert!(x + w >= 100 && x <= 1024 - 100 && y >= 28 && y <= 768 - 46, "{name} at {x},{y}"); }
}

#[test]
fn another_person_has_their_own() {
    let mut t = T::start(Home::new());
    t.reopen(true);
    t.d.close(App::Terminal);
    t.wait(3_000);
    // `become bob`: what is open here is still what alice opened.
    t.h.who = "bob";
    t.d.shell_effects(vec![Effect::UserChanged], &mut t.h);
    t.reopen(true);
    t.d.close(App::Files);
    t.wait(5_000);
    assert_eq!(t.h.list(), None);
    t.h.who = "alice";
    t.d.shell_effects(vec![Effect::UserChanged], &mut t.h);
    t.wait(5_000);
    assert!(!t.h.list().unwrap().contains("Files"), "she closed it as bob: {:?}", t.h.list());
}

#[test]
fn a_desktop_that_failed_opens_nothing() {
    let mut t = T::start(Home::new());
    t.reopen(true);
    t.d.close(App::Terminal);
    t.wait(3_000);
    let kept = t.h.list().cloned();
    let mut d = Desktop::new(1280, 800, common::fonts(), &mut t.h, Vec::new(), "08:30".into());
    d.lock(FAILED, &mut t.h);
    d.resume(&mut t.h, 1_000, false);
    let mut t = T { d, h: t.h, now: 1_000 };
    assert_eq!(t.d.wins.len(), 2);
    t.wait(5_000);
    assert_eq!(t.h.list().cloned(), kept, "what was open is there for the next start");
}

#[test]
fn a_damaged_list_does_no_harm() {
    for text in ["", "nonsense", "desk 9\n", "desk 0\n0 + . 1 2 3 4 own Files\n", "desk 3\n3 - f -32768 32767 32767 1 own Settings\t99999\n0 + . 1 1 1 1 app -x\t/\n"] {
        let mut h = Home::new();
        h.keep("reopen", "on").unwrap();
        h.files.insert("/home/alice/.aura-windows".into(), text.into());
        let mut t = T::start(h);
        t.wait(3_000);
        assert!(t.h.started.is_empty());
    }
}

#[test]
fn the_switch_in_settings() {
    let mut t = T::start(Home::new());
    t.d.ensure_open(App::Settings, &mut t.h);
    t.ev(Event::Key(Key::Tab));
    let page = aurora_gfx::sysui::settings_page(t.d.wins.last().unwrap().r);
    t.d.settings.page = 2;
    let r = aurora_gfx::sysui::again_rect(page.w);
    let press = |t: &mut T| { t.ev(Event::Pointer { x: (page.x + r.x + r.w - 40.0) as i32, y: (page.y + r.y + 20.0) as i32 }); t.ev(Event::Button(true)); t.ev(Event::Button(false)); };
    press(&mut t);
    assert!(t.d.settings.look.again && t.h.files["/home/alice/.aura-prefs"].contains("reopen on"));
    t.wait(3_000);
    assert!(t.h.list().unwrap().contains("own Settings\t2\n"), "{:?}", t.h.list());
    press(&mut t);
    assert!(!t.d.settings.look.again && t.h.list().is_none());
}
