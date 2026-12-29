//! The shelf: what is kept on it, what is open beside that, its menus, and the icons programs bring.
mod common;
use aurora_gfx::a11y::{Node, Role};
use aurora_gfx::provider::{AppFace, Effect, Found, Item, Provider, Run};
use aurora_gfx::{App, Desktop, Event, Key};
use std::collections::BTreeMap;

const RED: &str = "#C02020 #801010; disc 50 50 30 #FFFFFF";
const BLUE: &str = "#2040C0 #102080; box 20 20 60 60 8 #FFFFFF";

/// Two people with what they keep, and the apps there are.
struct Sys { who: &'static str, kept: BTreeMap<(&'static str, String), String>, apps: Vec<AppFace>, asked: Vec<String> }
impl Provider for Sys {
    fn user_name(&self) -> String { self.who.into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { format!("/home/{}", self.who) }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, _: &str) -> Result<Vec<Item>, String> { Ok(Vec::new()) }
    fn read_text(&mut self, p: &str) -> Result<String, String> {
        if !p.ends_with("/.aura-prefs") { return Err("no".into()); }
        Ok(self.kept.iter().filter(|(k, _)| k.0 == self.who).map(|(k, v)| format!("{} {v}\n", k.1)).collect())
    }
    fn is_dir(&mut self, _: &str) -> Option<bool> { None }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, _: &str) -> Run { Run::default() }
    fn start_app(&mut self, app: &str, file: &str) -> Result<(), String> {
        self.asked.push(format!("{app} {file}").trim().into());
        if self.app_face(app).is_some() { Ok(()) } else { Err("no such installed app".into()) }
    }
    fn app_face(&mut self, app: &str) -> Option<AppFace> { self.apps.iter().find(|a| a.name == app || a.title == app).cloned() }
    fn keep(&mut self, key: &str, value: &str) -> Result<(), String> { self.kept.insert((self.who, key.into()), value.into()); Ok(()) }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
}

fn face(name: &str, title: &str, icon: &str) -> AppFace { AppFace { name: name.into(), title: title.into(), icon: icon.into() } }

struct T { d: Desktop, p: Sys }
impl T {
    fn new() -> T {
        let p = Sys { who: "alice", kept: BTreeMap::new(), apps: vec![face("paint", "Paint", RED), face("tunes", "Tunes", "")], asked: Vec::new() };
        let mut t = T { d: common::desktop(), p };
        while let Some(a) = t.d.focused() { t.d.close(a); }
        t.d.tick(1_000, &mut t.p);
        t.d.render();
        t.d.set_verify(true);
        t.draw();
        t
    }
    fn draw(&mut self) {
        self.d.render();
        self.d.take_damage();
        let bad: Vec<&String> = self.d.trace.iter().filter(|t| t.contains("changed outside") || t.contains("differ from a full composition")).collect();
        assert!(bad.is_empty(), "{bad:?}");
    }
    fn ev(&mut self, e: Event) { self.d.handle(e, &mut self.p); self.draw(); }
    fn key(&mut self, k: Key) { self.ev(Event::Key(k)); }
    fn shelf(&self) -> Node { self.d.a11y_tree().children.into_iter().find(|n| n.role == Role::Toolbar).expect("the shelf") }
    /// What is on it, with a dot after what is open.
    fn on(&self) -> String { self.shelf().children.iter().map(|n| format!("{}{}", n.name, if n.value == "running" { "." } else { "" })).collect::<Vec<_>>().join(", ") }
    fn to(&mut self, name: &str) {
        let r = self.shelf().children.into_iter().find(|n| n.name == name).unwrap_or_else(|| panic!("{name} is not on the shelf: {}", self.on())).bounds;
        self.ev(Event::Pointer { x: (r.x + r.w * 0.5) as i32, y: (r.y + r.h * 0.5) as i32 });
    }
    fn click(&mut self, name: &str) { self.to(name); self.ev(Event::Button(true)); self.ev(Event::Button(false)); }
    /// A window of the program `prog`, as the kernel makes one.
    fn window(&mut self, id: u32, prog: &str, title: &str) { self.d.meet(prog, &mut self.p); self.d.surface_from(prog, id, 200, 120, title).expect("a window"); self.draw(); }
    /// The menu of an item, and what is on it: a tick before what is chosen, brackets around what cannot be.
    fn menu(&mut self, name: &str) -> String { self.to(name); self.ev(Event::Menu); self.menu_text() }
    fn menu_text(&self) -> String {
        let m = self.d.menu.as_ref().expect("a menu");
        m.items.iter().map(|i| { let t = format!("{}{}", if i.tick { "*" } else { "" }, i.text); if i.on { t } else { format!("[{t}]") } }).collect::<Vec<_>>().join(", ")
    }
    fn pick(&mut self, name: &str) {
        let (x, y) = { let m = self.d.menu.as_ref().expect("a menu"); let r = m.row(m.items.iter().position(|i| i.text == name).expect(name)); (r.x + r.w * 0.5, r.y + r.h * 0.5) };
        self.ev(Event::Pointer { x: x as i32, y: y as i32 });
        self.ev(Event::Button(true));
        self.ev(Event::Button(false));
        assert!(self.d.menu.is_none());
    }
    fn kept(&self) -> Option<&str> { self.p.kept.get(&(self.p.who, "shelf".to_string())).map(|s| s.as_str()) }
    fn sign_in(&mut self, who: &'static str) {
        self.d.lock("away", &mut self.p);
        self.draw();
        self.p.who = who;
        self.d.resume(&mut self.p, 2_000, false);
        while let Some(a) = self.d.focused() { self.d.close(a); }
        self.d.tick(20_000, &mut self.p);
        self.draw();
    }
}

#[test]
fn what_is_open_stands_beside_what_is_kept() {
    let mut t = T::new();
    assert_eq!(t.on(), "Files, Terminal, Find, Settings, Notes, Public folder");
    t.d.ensure_open(App::Terminal, &mut t.p);
    t.d.ensure_open(App::Player, &mut t.p);
    t.window(7, "paint", "sea.png");
    t.window(8, "paint", "sky.png");
    // One that is no app has a place for each window, called what the window is.
    t.window(9, "", "Demo");
    assert_eq!(t.on(), "Files, Terminal., Find, Settings, Notes, Player., Paint., Demo., Public folder");
    // Put away it is open all the same, and it goes with its last window.
    t.d.handle(Event::Key(Key::CloseWindow), &mut t.p);
    assert_eq!(t.on(), "Files, Terminal., Find, Settings, Notes, Player., Paint., Public folder");
    t.d.surface_gone(7);
    t.draw();
    assert_eq!(t.on(), "Files, Terminal., Find, Settings, Notes, Player., Paint., Public folder");
    t.d.surface_gone(8);
    t.d.close(App::Player);
    t.draw();
    assert_eq!(t.on(), "Files, Terminal., Find, Settings, Notes, Public folder");
}

#[test]
fn a_click_starts_shows_and_goes_through_the_windows() {
    let mut t = T::new();
    t.window(7, "paint", "sea.png");
    t.window(8, "paint", "sky.png");
    t.window(9, "tunes", "Tunes");
    let front = |t: &T| t.d.focused_client();
    // First the one that was used last, then the others in turn.
    t.click("Paint");
    assert_eq!(front(&t), Some(8));
    t.click("Paint");
    assert_eq!(front(&t), Some(7));
    t.click("Paint");
    assert_eq!(front(&t), Some(8));
    // One of its windows that was put away comes back when it is its turn, and not before.
    t.key(Key::Place(aurora_gfx::desktop::Way::Down));
    t.click("Tunes");
    t.click("Paint");
    assert_eq!(front(&t), Some(7));
    t.click("Paint");
    assert_eq!(front(&t), Some(8));
    // Kept, and closed: a click starts it.
    assert_eq!(t.menu("Paint"), "sea.png, *sky.png, New Window, Keep on the Shelf, Close All Windows");
    t.pick("Keep on the Shelf");
    assert_eq!(t.kept(), Some("files terminal find settings notes app/paint"));
    t.menu("Paint");
    t.pick("Close All Windows");
    assert_eq!(t.on(), "Files, Terminal, Find, Settings, Notes, Paint, Tunes., Public folder");
    assert!(t.p.asked.is_empty());
    t.click("Paint");
    assert_eq!(t.p.asked, ["paint"]);
    // From its menu it starts once more though it is open.
    t.window(7, "paint", "sea.png");
    t.menu("Paint");
    t.pick("New Window");
    assert_eq!(t.p.asked, ["paint", "paint"]);
}

#[test]
fn everybody_has_a_shelf_of_their_own() {
    let mut t = T::new();
    assert_eq!(t.menu("Terminal"), "Open, *Keep on the Shelf, Move Left, Move Right");
    t.pick("Keep on the Shelf");
    assert_eq!(t.menu("Files"), "Open, *Keep on the Shelf, [Move Left], Move Right");
    t.pick("Move Right");
    assert_eq!((t.on(), t.kept()), ("Find, Files, Settings, Notes, Public folder".into(), Some("find files settings notes")));
    assert_eq!(t.menu("Public folder"), "Open");
    t.key(Key::Escape);
    t.sign_in("bob");
    assert_eq!((t.on(), t.kept()), ("Files, Terminal, Find, Settings, Notes, Public folder".into(), None));
    t.sign_in("alice");
    assert_eq!(t.on(), "Find, Files, Settings, Notes, Public folder");
    // With nothing kept the public folder is still there, and so is what is open.
    for n in ["Find", "Files", "Settings", "Notes"] { t.menu(n); t.pick("Keep on the Shelf"); }
    assert_eq!((t.on(), t.kept()), ("Public folder".into(), Some("-")));
    t.d.ensure_open(App::Files, &mut t.p);
    t.draw();
    assert_eq!(t.on(), "Files., Public folder");
    t.sign_in("alice");
    assert_eq!(t.on(), "Public folder");
}

#[test]
fn a_program_that_was_removed_goes_from_the_shelf() {
    let mut t = T::new();
    t.p.kept.insert(("alice", "shelf".into()), "app/paint files app/gone app/tunes".into());
    t.sign_in("alice");
    assert_eq!(t.on(), "Paint, Files, Tunes, Public folder");
    // Removed in the Terminal. A click on one that has gone says so, and it goes, too.
    t.p.apps.remove(0);
    t.d.shell_effects(vec![Effect::Clear], &mut t.p);
    t.draw();
    assert_eq!(t.on(), "Files, Tunes, Public folder");
    t.p.apps.clear();
    t.click("Tunes");
    assert_eq!(t.on(), "Files, Public folder");
    // Back again, it is where it was: nobody took it off the shelf.
    t.p.apps.push(face("paint", "Paint", BLUE));
    t.d.shell_effects(vec![Effect::Clear], &mut t.p);
    t.draw();
    assert_eq!(t.on(), "Paint, Files, Public folder");
}

#[test]
fn by_keyboard() {
    let mut t = T::new();
    t.window(7, "paint", "sea.png");
    t.key(Key::FocusShelf);
    assert_eq!(t.d.a11y_tree().focused().map(|n| n.name.clone()), Some("Files".into()));
    for _ in 0..5 { t.key(Key::Right); }
    assert_eq!(t.d.a11y_tree().focused().map(|n| n.name.clone()), Some("Paint".into()));
    // Its menu, and the shelf has the keyboard again after it: it can be moved step by step.
    t.key(Key::ContextMenu);
    assert_eq!(t.menu_text(), "*sea.png, New Window, Keep on the Shelf, Close Window");
    for _ in 0..2 { t.key(Key::Down); }
    t.key(Key::Enter);
    for _ in 0..3 {
        t.key(Key::ContextMenu);
        for _ in 0..3 { t.key(Key::Down); }
        t.key(Key::Enter);
    }
    assert_eq!(t.kept(), Some("files terminal app/paint find settings notes"));
    assert_eq!(t.d.a11y_tree().focused().map(|n| n.name.clone()), Some("Paint".into()));
    // Enter on it: its window.
    t.key(Key::Enter);
    assert_eq!(t.d.focused_client(), Some(7));
    // What the keyboard was on may go meanwhile.
    t.window(9, "", "Demo");
    t.key(Key::FocusShelf);
    for _ in 0..6 { t.key(Key::Right); }
    assert_eq!(t.d.a11y_tree().focused().map(|n| n.name.clone()), Some("Demo".into()));
    t.d.surface_gone(9);
    t.draw();
    t.key(Key::Right);
    assert_eq!(t.d.a11y_tree().focused().map(|n| n.name.clone()), Some("Terminal".into()));
}

#[test]
fn from_the_right_it_moves_the_way_it_says() {
    let mut t = T::new();
    t.d.locale.rtl = true;
    t.d.set_theme(false);
    t.draw();
    // The first is on the right.
    assert_eq!(t.menu("Files"), "Open, *Keep on the Shelf, Move Left, [Move Right]");
    t.pick("Move Left");
    assert_eq!(t.kept(), Some("terminal files find settings notes"));
    let x = |t: &T, n: &str| t.shelf().children.iter().find(|c| c.name == n).unwrap().bounds.x;
    assert!(x(&t, "Terminal") > x(&t, "Files") && x(&t, "Files") > x(&t, "Find"));
}

/// The icon a program brings shows on its window and the shelf, and a renewed one as soon as it is there.
#[test]
fn icons() {
    let mut t = T::new();
    t.window(7, "paint", "sea.png");
    let at = |t: &T| { let r = t.shelf().children.into_iter().find(|n| n.name == "Paint").unwrap().bounds; t.d.back().px[(r.y + 7.0) as usize * t.d.back().w + (r.x + r.w * 0.5) as usize] };
    let (r, g, b) = { let c = at(&t); (c >> 16 & 255, c >> 8 & 255, c & 255) };
    assert!(r > 2 * g && r > 2 * b, "{r} {g} {b}");
    t.p.apps[0] = face("paint", "Paint", BLUE);
    t.d.shell_effects(vec![Effect::Clear], &mut t.p);
    t.draw();
    let (r, g, b) = { let c = at(&t); (c >> 16 & 255, c >> 8 & 255, c & 255) };
    assert!(b > 2 * r && b > 2 * g, "{r} {g} {b}");
}

#[test]
fn a_full_shelf_stays_on_the_screen() {
    let mut t = T::new();
    for a in [App::Player, App::TaskManager, App::Software, App::Settings] { t.d.ensure_open(a, &mut t.p); }
    for id in 0..16 { t.window(7 + id, "", &format!("Window {id}")); }
    let all = t.shelf().children;
    assert_eq!(all.len(), 6 + 3 + 16);
    assert!(all[0].bounds.x > 12.0 && all.last().map(|n| n.bounds.x + n.bounds.w).unwrap() < 1280.0 - 12.0);
    assert!(all.windows(2).all(|w| w[0].bounds.x + w[0].bounds.w < w[1].bounds.x), "none over another");
    // Each can be pressed.
    t.click("Window 3");
    assert_eq!(t.d.focused_client(), Some(10));
    t.click("Window 15");
    assert_eq!(t.d.focused_client(), Some(22));
}

#[test]
fn the_task_manager_shows_windows_of_programs_too() {
    let mut t = T::new();
    t.d.ensure_open(App::Files, &mut t.p);
    t.d.meet("paint", &mut t.p);
    t.window(7, "paint", "A tree");
    t.window(8, "", "Demo");
    t.d.ensure_open(App::TaskManager, &mut t.p);
    t.draw();
    let tree = t.d.a11y_tree();
    let win = tree.children.iter().find(|n| n.role == Role::Window && n.name == "Task Manager").unwrap();
    let list: Vec<&str> = win.children.iter().find(|n| n.role == Role::List).unwrap().children.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(list, ["Files", "A tree", "Demo"]);
}

#[test]
fn what_is_kept_is_checked() {
    use aurora_gfx::desktop::look::known;
    for ok in ["-", "files", "files app/paint terminal", "tasks software player"] { assert!(known("shelf", ok), "{ok}"); }
    let long = (0..21).map(|n| format!("app/a{n}")).collect::<Vec<_>>().join(" ");
    for no in ["", "files files", "public", "files  notes", "app/", "app/../x", "app/Pa int", "paint", "- files", &long] { assert!(!known("shelf", no), "{no}"); }
}
