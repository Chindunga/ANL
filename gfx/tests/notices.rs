//! Notifications with buttons: what each does, where it is drawn and pressed, by pointer and by keyboard; what programs may do
//! with theirs; and the sound.
mod common;
use aurora_gfx::a11y::{Node, Role};
use aurora_gfx::provider::{Act, Effect, Found, Item, Provider, Run};
use aurora_gfx::{centre, lock, App, Desktop, Event, Key};

/// A person with a picture in their folder, and a printer.
#[derive(Default)]
struct Sys { ran: Vec<String>, kept: Vec<(String, String)>, prefs: String, opened: Vec<String> }
impl Provider for Sys {
    fn user_name(&self) -> String { "alice".into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { "/home/alice".into() }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, p: &str) -> Result<Vec<Item>, String> {
        let file = |n: &str| Item { name: n.into(), folder: false, public: false, size: 5, encrypted: false, system: false, changed: 0 };
        Ok(if p == "/home/alice/Pictures" { vec![file("a.txt"), file("shot.txt"), file("z.txt")] } else { Vec::new() })
    }
    fn read_text(&mut self, p: &str) -> Result<String, String> { if p.ends_with("/.aura-prefs") { return Ok(self.prefs.clone()); } self.opened.push(p.into()); Ok("words".into()) }
    fn is_dir(&mut self, p: &str) -> Option<bool> { match p { "/home/alice/Pictures" => Some(true), "/home/alice/Pictures/shot.txt" => Some(false), _ => None } }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, l: &str) -> Run { self.ran.push(l.into()); Run::default() }
    fn keep(&mut self, key: &str, value: &str) -> Result<(), String> { self.kept.push((key.into(), value.into())); Ok(()) }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
}

const W: f32 = 1280.0;
const SHOT: &str = "/home/alice/Pictures/shot.txt";
const NOTICE: u8 = 13;
struct T { d: Desktop, p: Sys, now: u64 }
impl T {
    fn new() -> T { let mut t = T { d: common::desktop(), p: Sys::default(), now: 1_000 }; t.d.set_verify(true); t.d.tick(t.now, &mut t.p); t.d.render(); t }
    fn after(&mut self, ms: u64) { self.now += ms; self.d.tick(self.now, &mut self.p); self.d.render(); }
    fn key(&mut self, k: Key) { self.d.handle(Event::Key(k), &mut self.p); self.d.render(); }
    fn point(&mut self, x: f32, y: f32) { self.d.handle(Event::Pointer { x: x as i32, y: y as i32 }, &mut self.p); }
    fn click(&mut self, x: f32, y: f32) {
        self.point(x, y);
        for on in [true, false] { self.d.handle(Event::Button(on), &mut self.p); }
        self.d.render();
    }
    /// The middle of button `k` of the toast.
    fn button(&self, k: usize) -> (f32, f32) {
        let t = self.d.toast.as_ref().expect("a toast");
        let b = centre::button_rect(lock::toast_rect(W, t), &t.labels(), k);
        (b.x + b.w / 2.0, b.y + b.h / 2.0)
    }
    fn press(&mut self, k: usize) { let (x, y) = self.button(k); self.click(x, y); }
    fn told(&mut self) -> Vec<(u32, i32, i32)> { std::mem::take(&mut self.d.surface_events).into_iter().filter(|e| e.1 == NOTICE).map(|e| (e.0, e.2, e.3)).collect() }
    fn front(&self) -> Option<App> { self.d.wins.iter().rev().find(|w| !w.min).map(|w| w.app) }
}
fn all<'a>(n: &'a Node, role: Role, to: &mut Vec<&'a Node>) { if n.role == role { to.push(n); } for c in &n.children { all(c, role, to); } }
fn names(t: &T, role: Role) -> Vec<String> { let tree = t.d.a11y_tree(); let mut v = Vec::new(); all(&tree, role, &mut v); v.iter().map(|n| n.name.clone()).collect() }

fn shot() -> Vec<Act> { vec![Act::Open(SHOT.into()), Act::Show(SHOT.into())] }

#[test]
fn its_buttons_do_what_they_say_and_then_it_is_over() {
    let mut t = T::new();
    t.d.notify_with("Screenshot", "Pictures  ·  shot.txt", false, shot());
    t.after(10); t.after(500);
    assert_eq!(t.d.toast.as_ref().unwrap().labels(), ["Open", "Show in Files"]);
    assert!(["Open", "Show in Files"].iter().all(|w| names(&t, Role::Button).iter().any(|n| n == w)));
    t.press(1);
    assert_eq!((t.front(), t.d.files.path.as_str(), t.d.files.sel), (Some(App::Files), "/home/alice/Pictures", Some(1)));
    assert!(t.d.toast.is_none() && t.d.centre.notes.is_empty());
    t.after(3_000);
    t.d.notify_with("Screenshot", "", false, shot());
    t.after(10); t.after(500);
    t.press(0);
    assert!(t.p.opened.iter().any(|p| p == SHOT), "{:?}", t.p.opened);
    // The rest of the notification does nothing but put it away: it stays in the centre.
    t.d.notify_with("Screenshot", "", false, shot());
    t.after(10); t.after(500);
    let r = lock::toast_rect(W, t.d.toast.as_ref().unwrap());
    t.click(r.x + 20.0, r.y + 20.0);
    assert!(t.d.toast.is_none() && t.d.centre.notes.len() == 1);
    // What is gone meanwhile is said.
    t.d.notify_with("Copied", "x", false, vec![Act::Show("/home/alice/x".into())]);
    t.after(10); t.after(500);
    t.press(0);
    assert_eq!(t.d.toast.as_ref().unwrap().title, "It is not there any more");
}

#[test]
fn the_system_s_own_places() {
    let mut t = T::new();
    for (act, app) in [(Act::Printers, App::Settings), (Act::Software, App::Software)] {
        t.d.shell_effects(vec![Effect::Notify("Note".into(), "text".into(), true, vec![act])], &mut t.p);
        t.after(10); t.after(500);
        t.press(0);
        assert_eq!(t.front(), Some(app));
    }
    assert_eq!(aurora_gfx::theme::page_name(t.d.settings.page), "Printers");
    t.d.surface_new(7, 300, 200, "Demo").expect("a window");
    t.d.app_crashed(7, "demo", "it was ended");
    t.after(10); t.after(500);
    assert_eq!(t.d.toast.as_ref().unwrap().labels(), ["Reopen"]);
    t.press(0);
    assert_eq!(t.p.ran, ["run demo"]);
}

#[test]
fn by_keyboard_in_the_centre() {
    let mut t = T::new();
    t.d.notify_with("Older", "", false, vec![Act::Reopen("older".into())]);
    t.d.notify_with("Screenshot", "", false, vec![Act::Reopen("one".into()), Act::Reopen("two".into())]);
    t.key(Key::Notifications);
    let value = |t: &T| { let tree = t.d.a11y_tree(); let mut v = Vec::new(); all(&tree, Role::ListItem, &mut v); v.iter().find(|n| n.name == "Screenshot").unwrap().value.clone() };
    assert!(value(&t).ends_with("Enter: Reopen, Left and right: the other button"), "{}", value(&t));
    t.key(Key::Right);
    assert_eq!((t.d.centre.at, t.d.centre.pick), (Some(2), 1));
    // One that arrives does not move the keyboard to another.
    t.d.notify("New", "", false);
    assert_eq!((t.d.centre.at, t.d.centre.pick), (Some(3), 1));
    t.key(Key::Enter);
    assert_eq!(t.p.ran, ["run two"]);
    assert!(!t.d.centre.open && t.d.centre.notes.len() == 2);
    // On past the last button goes to the next one, and back.
    t.key(Key::Notifications);
    t.key(Key::Right);
    assert_eq!((t.d.centre.at, t.d.centre.pick), (Some(3), 0));
    t.key(Key::Right);
    t.key(Key::Left);
    assert_eq!(t.d.centre.at, Some(2));
    // Enter on one with nothing to do does nothing.
    t.key(Key::Enter);
    assert!(t.d.centre.open && t.d.centre.notes.len() == 2);
}

#[test]
fn in_the_centre_each_button_is_where_it_is_drawn() {
    let mut t = T::new();
    t.d.notify_with("Two", "a long text that needs more room than there is beside two buttons", false, vec![Act::Reopen("one".into()), Act::Show(SHOT.into())]);
    t.d.notify("None", "", false);
    t.key(Key::Notifications);
    let labels = ["Reopen", "Show in Files"];
    let b = centre::button_rect(centre::row_rect(W, 1), &labels, 0);
    let c = centre::button_rect(centre::row_rect(W, 1), &labels, 1);
    assert!(b.x + b.w < c.x && c.x + c.w <= centre::row_rect(W, 1).x + centre::row_rect(W, 1).w);
    t.click(b.x + 3.0, b.y + 3.0);
    assert_eq!(t.p.ran, ["run one"]);
}

#[test]
fn a_program_s_notification_tells_it_and_goes_back_to_it() {
    let mut t = T::new();
    t.d.surface_new(7, 300, 200, "Clock").expect("a window");
    t.after(10);
    t.d.ensure_open(App::Files, &mut t.p);
    assert_eq!(t.d.surface_notify_act(7, 1, false, "Timer\n0:10 is over\nStop\n1 more minute"), "ok");
    t.after(10); t.after(500);
    assert_eq!((t.d.toast.as_ref().unwrap().title.as_str(), t.d.toast.as_ref().unwrap().labels()), ("Clock · Timer", vec!["Stop", "1 more minute"]));
    t.press(1);
    // The program hears of it, and its window stays behind.
    assert_eq!((t.told(), t.front()), (vec![(7, 1, 1)], Some(App::Files)));
    assert!(t.d.centre.notes.is_empty());
    // The notification itself brings the window to the front.
    t.d.surface_notify_act(7, 2, false, "Timer\nover");
    t.after(10); t.after(500);
    let r = lock::toast_rect(W, t.d.toast.as_ref().unwrap());
    t.click(r.x + 100.0, r.y + 30.0);
    assert_eq!((t.told(), t.front()), (vec![(7, 2, -1)], Some(App::Client(0))));
    // Also one without a number, of which the program hears nothing.
    t.d.ensure_open(App::Files, &mut t.p);
    t.d.surface_notify(7, "Hello\nthere");
    t.key(Key::Notifications);
    t.key(Key::Enter);
    assert_eq!((t.told(), t.front()), (vec![], Some(App::Client(0))));
}

#[test]
fn a_program_replaces_its_own_and_takes_it_back() {
    let mut t = T::new();
    for (id, name) in [(7, "Clock"), (8, "Mail")] { t.d.surface_new(id, 300, 200, name).expect("a window"); }
    t.d.surface_notify_act(7, 1, false, "One\n\nStop");
    t.d.surface_notify_act(8, 1, false, "Other\n\nRead");
    t.d.surface_notify_act(7, 1, false, "Two\n\nStop");
    let titles = |t: &T| t.d.centre.notes.iter().map(|n| n.title.clone()).collect::<Vec<_>>();
    assert_eq!(titles(&t), ["Clock · Two", "Mail · Other"]);
    t.after(10); t.after(500);
    assert_eq!(t.d.surface_notify_act(7, 1, false, ""), "ok");
    assert!(t.d.toast.is_none() && titles(&t) == ["Mail · Other"]);
    t.after(10);
    // Not another's, nor twice, nor one without a number.
    t.d.surface_notify(7, "Plain");
    assert_eq!([t.d.surface_notify_act(7, 1, false, ""), t.d.surface_notify_act(7, 0, false, "")], ["ok gone", "ok gone"]);
    assert_eq!(titles(&t), ["Clock · Plain", "Mail · Other"]);
    // Its window is gone: what it said stays, without buttons that nobody hears.
    t.d.surface_notify_act(8, 2, false, "Last\n\nRead\nLater");
    t.after(10); t.after(500);
    t.d.surface_gone(8);
    t.after(10);
    assert!(t.d.centre.notes.iter().all(|n| n.acts.is_empty()) && t.d.toast.as_ref().unwrap().acts.is_empty() && titles(&t).len() == 3);
    t.click(W - 200.0, 70.0);
    assert!(t.told().is_empty());
}

#[test]
fn what_a_program_may_not_put_in_one() {
    let mut t = T::new();
    t.d.surface_new(7, 300, 200, "Clock").expect("a window");
    for text in ["T\nb\n1\n2\n3", "T\nb\n", "T\nb\n12345678901234567", "T\nb\na\tb", "T\nb\n   "] { assert!(t.d.surface_notify_act(7, 1, false, text).starts_with("err 22 "), "{text:?}"); }
    assert!(t.d.surface_notify_act(7, 0, false, "T\nb\nStop").starts_with("err 22 "));
    assert!(t.d.surface_notify_act(9, 1, false, "T\nb\nStop").starts_with("err 2 "));
    assert!(t.d.centre.notes.is_empty());
    // One program cannot push what others said out of the centre.
    t.d.notify("Disk", "failing", true);
    for n in 0..60 { t.d.surface_notify(7, &format!("{n}")); }
    assert!(t.d.centre.notes.len() == 11 && t.d.centre.notes.iter().any(|n| n.title == "Disk") && t.d.centre.notes[0].title.ends_with("59"));
}

#[test]
fn nothing_can_be_done_about_one_on_the_sign_in_screen() {
    let mut t = T::new();
    t.d.notify_with("Not printed", "x", true, vec![Act::Printers]);
    t.after(10); t.after(500);
    let at = t.button(0);
    t.d.lock("test", &mut t.p);
    t.d.render();
    assert!(t.d.toast.as_ref().unwrap().acts.is_empty());
    t.click(at.0, at.1);
    assert!(t.d.locked.is_some() && t.front() != Some(App::Settings));
    t.d.notify_with("Not printed", "y", true, vec![Act::Printers]);
    t.after(10);
    assert!(t.d.toast.as_ref().unwrap().acts.is_empty() && t.d.centre.notes[0].acts.len() == 1);
}

#[test]
fn it_stays_while_the_pointer_is_on_it() {
    let mut t = T::new();
    t.d.notify_with("Two", "", false, vec![Act::Software]);
    t.after(10); t.after(500);
    // One with something to do stays longer than one without.
    t.after(lock::TOAST_MS);
    assert!(t.d.toast.is_some());
    t.point(W - 100.0, 60.0);
    for _ in 0..40 { let at = t.d.next_wake().max(t.now + 1); t.now = at; t.d.tick(at, &mut t.p); t.d.render(); if at > 40_000 { break; } }
    assert!(t.d.toast.is_some());
    t.point(100.0, 400.0);
    t.after(2_000); t.after(10);
    assert!(t.d.toast.is_none());
}

#[test]
fn the_sound_once_and_not_when_it_is_not_wanted() {
    let mut t = T::new();
    t.d.notify("A", "", false);
    assert!(t.d.take_ring() && !t.d.take_ring());
    // Several in a row are one sound.
    t.after(500);
    t.d.notify("B", "", false);
    assert!(!t.d.take_ring());
    t.after(3_000);
    t.d.centre.dnd = true;
    t.d.notify("C", "", true);
    t.d.centre.dnd = false;
    assert!(!t.d.take_ring());
    // A program that makes one of its own.
    t.d.surface_new(7, 300, 200, "Clock").expect("a window");
    t.d.surface_notify_act(7, 1, true, "Timer\nover\nStop");
    assert!(!t.d.take_ring());
    // Off, in the volume panel, and kept; on again it is heard at once.
    let speaker = aurora_gfx::chrome::bar_speaker(W, false);
    t.click(speaker.0 + 4.0, speaker.1 + 8.0);
    let b = aurora_gfx::volume::bell_rect(W);
    t.click(b.x + 10.0, b.y + 10.0);
    t.after(3_000);
    t.d.notify("D", "", false);
    assert!(!t.d.take_ring() && t.p.kept == [("bell".into(), "off".into())]);
    t.key(Key::Char(' '));
    assert!(t.d.take_ring() && t.p.kept.last().unwrap().1 == "on");
    // Kept for the person: also at the next sign-in.
    t.p.prefs = "bell off\n".into();
    t.d.shell_effects(vec![Effect::UserChanged], &mut t.p);
    t.after(3_000);
    t.d.notify("E", "", false);
    assert!(!t.d.take_ring());
}

#[test]
fn from_the_terminal() {
    let mut t = T::new();
    t.d.notify_with("Two", "words", false, vec![Act::Reopen("one".into()), Act::Reopen("two".into())]);
    t.d.surface_new(7, 300, 200, "X").expect("a window");
    let run = |t: &mut T, l: &str| { t.d.shell_effects(vec![Effect::OpenApp("Terminal".into())], &mut t.p); for c in l.chars() { t.key(Key::Char(c)); } t.key(Key::Enter); };
    run(&mut t, "notifications");
    assert!(t.d.term.lines.iter().any(|l| l.contains("1. ") && l.contains("Two — words  [Reopen]  [Reopen]")), "{:?}", t.d.term.lines);
    run(&mut t, "notifications press 1 3");
    assert!(t.d.term.lines.iter().any(|l| l.contains("it has no such button")));
    run(&mut t, "notifications press 1 2");
    assert!(t.p.ran.iter().any(|r| r == "run two") && t.d.centre.notes.is_empty());
}
