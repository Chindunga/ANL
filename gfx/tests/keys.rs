//! Keys of one's own: the list where they are chosen, what they do then, and whose they are.
use aurora_gfx::keys::{Stroke, PLAIN};
use aurora_gfx::menubar;
use aurora_gfx::provider::{Effect, Found, Item, Provider, Run};
use aurora_gfx::{App, Desktop, Event, Key};
use std::collections::HashMap;
mod common;

struct Sys { user: &'static str, kept: HashMap<(&'static str, String), String>, started: Vec<(String, String)>, full: bool }
impl Provider for Sys {
    fn user_name(&self) -> String { self.user.into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { format!("/home/{}", self.user) }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, path: &str) -> Result<Vec<Item>, String> {
        let it = |name: &str, folder| Item { name: name.into(), folder, public: false, size: 7, encrypted: false, system: false, changed: 0 };
        Ok(match path { "/System/Applications" => vec![it("Text Editor.app", true), it("Files.app", true), it("Find.app", true)], "/Applications" => vec![it("chess.app", true), it("odd;name.app", true)], "/home/alice" => vec![it("Work", true), it("list.txt", false)], _ => Vec::new() })
    }
    fn read_text(&mut self, path: &str) -> Result<String, String> {
        if !path.ends_with("/.aura-prefs") { return Ok("one\ntwo".into()); }
        Ok(self.kept.iter().filter(|(k, _)| k.0 == self.user).map(|(k, v)| format!("{} {}\n", k.1, v)).collect())
    }
    fn keep(&mut self, k: &str, v: &str) -> Result<(), String> { if self.full { return Err("no space".into()); } self.kept.insert((self.user, k.into()), v.into()); Ok(()) }
    fn is_dir(&mut self, p: &str) -> Option<bool> { match p { "/home/alice/Work" => Some(true), "/home/alice/list.txt" => Some(false), _ => None } }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, _: &str) -> Run { Run::default() }
    fn start_app(&mut self, app: &str, file: &str) -> Result<(), String> { self.started.push((app.into(), file.into())); Ok(()) }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
}

struct T { d: Desktop, p: Sys }
impl T {
    fn new() -> T {
        let mut t = T { d: common::desktop(), p: Sys { user: "alice", kept: HashMap::new(), started: Vec::new(), full: false } };
        t.sign_in("alice");
        while let Some(a) = t.d.focused() { t.d.close(a); }
        t.d.tick(1_000, &mut t.p);
        t.d.render();
        t.d.set_verify(true);
        t
    }
    fn sign_in(&mut self, who: &'static str) { self.p.user = who; self.d.locked = None; self.d.shell_effects(vec![Effect::UserChanged], &mut self.p); }
    fn ev(&mut self, e: Event) {
        self.d.handle(e, &mut self.p);
        self.d.render();
        self.d.take_damage();
        let bad: Vec<&String> = self.d.trace.iter().filter(|t| t.contains("changed outside")).collect();
        assert!(bad.is_empty(), "{e:?}: {bad:?}");
    }
    fn key(&mut self, k: Key) { self.ev(Event::Key(k)); }
    fn press(&mut self, s: &str) { self.key(Key::Stroke(Stroke::parse(s).unwrap())); }
    fn open_list(&mut self) { self.press("Super+F10"); for _ in 0..12 { if self.focus().0 == "Keyboard Shortcuts" { break; } self.key(Key::Left); self.key(Key::End); for _ in 0..8 { if self.focus().0 == "Keyboard Shortcuts" { break; } self.key(Key::Up); } } self.key(Key::Enter); assert!(self.listed()); }
    /// What the reader says is chosen: its name and value.
    fn focus(&self) -> (String, String) { let t = self.d.a11y_tree(); t.focused().map(|n| (n.name.clone(), n.value.clone())).unwrap_or_default() }
    fn listed(&self) -> bool { self.d.a11y_tree().children.iter().any(|n| n.name == "Keyboard Shortcuts") }
    /// Goes to a line of the list.
    fn to(&mut self, name: &str) { self.key(Key::Home); for _ in 0..80 { if self.focus().0 == name { return; } self.key(Key::Down); } panic!("no {name}"); }
    fn kept(&self) -> &str { self.p.kept.get(&(self.p.user, "keys".into())).map_or("", |s| s) }
}

#[test]
fn the_standard_keys() {
    let mut t = T::new();
    t.press("Super+Space");
    assert!(t.d.find_open);
    t.press("Ctrl+Space");
    assert!(!t.d.find_open);
    t.d.ensure_open(App::Files, &mut t.p);
    t.press("Alt+F4");
    assert_eq!(t.d.focused(), None);
    // What nothing is for types nothing, and goes nowhere.
    t.d.ensure_open(App::Terminal, &mut t.p);
    t.press("Super+Q");
    t.press("Alt+B");
    assert_eq!(t.d.term.input, "");
    t.press("Super+L");
    assert!(t.d.locked.is_some());
}

#[test]
fn others_from_the_list() {
    let mut t = T::new();
    t.open_list();
    assert_eq!(t.focus(), ("Find apps, files and folders".into(), "Super+Space  Ctrl+Space".into()));
    t.to("Open Files");
    assert_eq!(t.focus().1, "");
    t.key(Key::Enter);
    assert_eq!(t.focus().1, "Press the new keys");
    // Not what types, nor what does something already: then it goes on waiting.
    t.key(Key::Char('e'));
    assert!(t.focus().1.contains("Hold Super or Alt"), "{:?}", t.focus());
    t.press("Super+L");
    assert!(t.focus().1.ends_with("Super+L: Lock the screen") && t.d.locked.is_none(), "{:?}", t.focus());
    t.press("Super+2");
    assert!(t.focus().1.ends_with("Super+2: Go to a desktop"));
    t.press("Super+E");
    assert_eq!((t.focus().1.as_str(), t.kept()), ("Super+E", "Super+E files"));
    // Escape leaves what is there, and then closes.
    t.key(Key::Enter);
    t.key(Key::Escape);
    assert_eq!(t.focus().1, "Super+E");
    // A held key does not choose, and does not open the same thing many times.
    t.to("Lock the screen");
    t.key(Key::Char(' '));
    t.ev(Event::Held(Key::Stroke(Stroke::parse("Super+Shift+Q").unwrap())));
    assert_eq!(t.focus().1, "Press the new keys");
    t.press("Super+Shift+Q");
    assert_eq!(t.kept(), "Super+E files;Super+Shift+Q lock");
    t.key(Key::Escape);
    assert!(!t.listed());
    t.press("Super+L");
    assert!(t.d.locked.is_none(), "it has others now");
    t.press("Super+E");
    assert_eq!(t.d.focused(), Some(App::Files));
    // The menus say the new ones; the log has no keys.
    t.press("Super+F10");
    let m = t.d.menu.as_ref().unwrap();
    assert!(!m.items.is_empty());
    assert!(t.d.trace.iter().any(|l| l == "keys: others for lock") && !t.d.trace.iter().any(|l| l.contains("Super+")), "{:?}", t.d.trace);
    t.key(Key::Escape);
    // On the sign-in screen the standard ones hold.
    t.press("Super+Shift+Q");
    assert!(t.d.locked.is_some());
    let zoom = t.d.zoom;
    t.press("Super+=");
    assert_eq!(t.d.zoom, zoom + 1);
    t.press("Super+E");
    assert!(t.p.started.is_empty());
}

#[test]
fn apps_and_files_by_a_key() {
    let mut t = T::new();
    t.open_list();
    // Those that are installed, but for the ones that come with the desktop and what cannot be written in the list.
    let l = |t: &T| { t.d.a11y_tree().children.iter().find(|n| n.name == "Keyboard Shortcuts").unwrap().children[0].children[0].pos.unwrap().1 };
    assert_eq!(l(&t) as usize, aurora_gfx::keys::ACTIONS.iter().filter(|a| a.free).count() + 2 + PLAIN.len());
    t.to("Open chess");
    t.key(Key::Enter);
    t.press("F9");
    t.to("Open Text Editor");
    t.key(Key::Enter);
    t.press("Super+T");
    assert_eq!(t.kept(), "F9 /Applications/chess.app;Super+T /System/Applications/Text Editor.app");
    // Nothing for the ones that cannot be changed.
    t.key(Key::End);
    t.key(Key::Enter);
    assert_eq!(t.focus(), ("Copy what is selected in the Terminal".into(), "Ctrl+Shift+C".into()));
    // The key works with the list open, which goes then.
    t.press("Super+T");
    assert_eq!((t.p.started.len(), t.listed()), (1, false));
    // By the shell: a folder, a file and one that is gone.
    t.d.shell_effects(vec![Effect::Look("keys".into(), "Super+W /home/alice/Work;Super+J /home/alice/list.txt;Super+K /home/alice/gone.txt".into())], &mut t.p);
    t.press("Super+W");
    assert_eq!((t.d.focused(), t.d.files.path.as_str()), (Some(App::Files), "/home/alice/Work"));
    t.press("Super+J");
    assert_eq!(t.d.focused(), Some(App::Notes));
    let told = t.d.centre.notes.len();
    t.press("Super+K");
    assert_eq!(t.d.centre.notes.len(), told + 1);
    assert!(!t.d.trace.iter().any(|l| l.contains("list.txt") && l.starts_with("keys")));
    // Not while something is asked, or on the lock screen.
    t.press("Super+L");
    t.press("Super+J");
    assert_eq!(t.p.started.len(), 1);
}

#[test]
fn they_are_the_persons() {
    let mut t = T::new();
    t.p.kept.insert(("alice", "keys".into()), "Super+E files;Super+Q close".into());
    t.p.kept.insert(("bob", "keys".into()), "Super+E nothing".into());
    t.sign_in("bob");
    t.sign_in("alice");
    while let Some(a) = t.d.focused() { t.d.close(a); }
    t.press("Super+E");
    assert_eq!(t.d.focused(), Some(App::Files));
    t.press("Alt+F4");
    assert_eq!(t.d.focused(), Some(App::Files));
    t.press("Super+Q");
    assert_eq!(t.d.focused(), None);
    // Back to the standard ones.
    t.open_list();
    t.to("Close the window");
    assert_eq!(t.focus().1, "Super+Q");
    t.key(Key::Delete);
    assert_eq!((t.focus().1.as_str(), t.kept()), ("Alt+F4", "Super+E files"));
    // What cannot be kept is said.
    t.p.full = true;
    let told = t.d.centre.notes.len();
    t.key(Key::Enter);
    t.press("Super+Q");
    assert_eq!((t.d.centre.notes.len(), t.kept()), (told + 1, "Super+E files"));
    t.key(Key::Escape);
    // Somebody else has their own, or none; nonsense is none.
    t.sign_in("bob");
    while let Some(a) = t.d.focused() { t.d.close(a); }
    t.press("Super+E");
    assert_eq!(t.d.focused(), None);
}

#[test]
fn the_list_by_the_pointer() {
    let mut t = T::new();
    t.open_list();
    let (w, h) = (1280.0, 800.0);
    let (r, n) = (menubar::keys_row(w, h, 1), menubar::keys_shown(h, 1000));
    let click = |t: &mut T, x: f32, y: f32| { t.ev(Event::Pointer { x: x as i32, y: y as i32 }); t.ev(Event::Button(true)); t.ev(Event::Button(false)); };
    click(&mut t, r.x + 30.0, r.y + 10.0);
    assert_eq!(t.focus(), ("The menus on the bar".into(), "Press the new keys".into()));
    t.press("Super+M");
    assert_eq!(t.kept(), "Super+M bar");
    // The wheel moves the lines; the last is the last.
    for _ in 0..40 { t.ev(Event::Wheel(1)); }
    let last = menubar::keys_row(w, h, n - 1);
    click(&mut t, last.x + 30.0, last.y + 10.0);
    assert_eq!(t.focus().1, "Ctrl+Shift+C");
    for _ in 0..40 { t.ev(Event::Wheel(-1)); }
    // Beside it: it goes, and nothing under the pointer is pressed.
    click(&mut t, 20.0, 400.0);
    assert!(!t.listed());
    // Every line is said to fit, in every language, on a low screen too.
    assert!(menubar::keys_rect(1024.0, 600.0).h <= 600.0 && menubar::keys_shown(600.0, 1000) >= menubar::KEY_ROWS_LEAST);

}
