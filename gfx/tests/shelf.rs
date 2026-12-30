//! The shelf: what is kept on it, what is open beside that, its menus, and the icons programs bring.
mod common;
use aurora_gfx::a11y::{Node, Role};
use aurora_gfx::provider::{Answer, AppFace, Effect, Found, Item, PromptReq, Provider, Run};
use aurora_gfx::{App, Desktop, Event, Key};
use std::collections::BTreeMap;

const RED: &str = "#C02020 #801010; disc 50 50 30 #FFFFFF";
const BLUE: &str = "#2040C0 #102080; box 20 20 60 60 8 #FFFFFF";

/// Two people with what they keep, and the apps there are.
struct Sys { who: &'static str, kept: BTreeMap<(&'static str, String), String>, apps: Vec<AppFace>, asked: Vec<String>, files: Vec<&'static str>, question: Option<PromptReq> }
impl Provider for Sys {
    fn user_name(&self) -> String { self.who.into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { format!("/home/{}", self.who) }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, dir: &str) -> Result<Vec<Item>, String> {
        let of = |n: &&str| Item { name: n.trim_end_matches('/').into(), folder: n.ends_with('/'), public: false, size: 5, encrypted: false, system: false, changed: 0 };
        Ok(if dir == self.home() { self.files.iter().map(of).collect() } else { Vec::new() })
    }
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
    fn pending_prompt(&mut self) -> Option<PromptReq> { self.question.clone() }
    fn answer_prompt(&mut self, _: Answer) { self.question = None; }
    fn opener(&mut self, ending: &str) -> Option<String> { self.apps.iter().find(|a| a.opens.iter().any(|e| e == ending)).map(|a| a.name.clone()) }
    fn app_face(&mut self, app: &str) -> Option<AppFace> { self.apps.iter().find(|a| a.name == app || a.title == app).cloned() }
    fn keep(&mut self, key: &str, value: &str) -> Result<(), String> { self.kept.insert((self.who, key.into()), value.into()); Ok(()) }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
}

fn face(name: &str, title: &str, icon: &str) -> AppFace { AppFace { name: name.into(), title: title.into(), icon: icon.into(), opens: Vec::new() } }

struct T { d: Desktop, p: Sys }
impl T {
    fn new() -> T {
        let p = Sys { who: "alice", kept: BTreeMap::new(), apps: vec![face("paint", "Paint", RED), face("tunes", "Tunes", "")], asked: Vec::new(), files: Vec::new(), question: None };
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
    fn on(&self) -> String { self.shelf().children.iter().map(|n| format!("{}{}", n.name, if n.value.starts_with("running") { "." } else { "" })).collect::<Vec<_>>().join(", ") }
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

/// Where something is, for the pointer.
fn middle(r: aurora_gfx::desktop::Rect) -> (i32, i32) { ((r.x + r.w * 0.5) as i32, (r.y + r.h * 0.5) as i32) }

impl T {
    fn at(&self, name: &str) -> (i32, i32) { middle(self.shelf().children.into_iter().find(|n| n.name == name).unwrap_or_else(|| panic!("{name}: {}", self.on())).bounds) }
    fn go(&mut self, (x, y): (i32, i32)) { self.ev(Event::Pointer { x, y }); }
    /// Takes hold of what is at `from` and brings it to `to`, on the way as a hand does.
    fn take(&mut self, from: (i32, i32), to: (i32, i32)) {
        self.go(from);
        self.ev(Event::Button(true));
        for i in 1..=8 { self.go((from.0 + (to.0 - from.0) * i / 8, from.1 + (to.1 - from.1) * i / 8)); }
    }
    fn said(&self, what: &str) -> bool { self.d.trace.iter().any(|t| t == what) }
    /// A file in the window of Files.
    fn file(&self, name: &str) -> (i32, i32) {
        fn find(n: &Node, name: &str) -> Option<aurora_gfx::desktop::Rect> { if n.role == Role::ListItem && n.name.starts_with(name) { Some(n.bounds) } else { n.children.iter().find_map(|c| find(c, name)) } }
        middle(find(&self.d.a11y_tree(), name).unwrap_or_else(|| panic!("{name} is not in Files")))
    }
}

#[test]
fn an_icon_is_dragged_to_where_it_belongs() {
    for rtl in [false, true] {
        let mut t = T::new();
        t.d.locale.rtl = rtl;
        t.d.set_theme(false);
        t.draw();
        let to = t.at("Settings");
        t.take(t.at("Files"), to);
        // It shows already what letting go makes of it, and nothing is kept yet.
        assert_eq!((t.on(), t.kept()), ("Terminal, Find, Settings, Files, Notes, Public folder".into(), None));
        t.ev(Event::Button(false));
        assert_eq!((t.on(), t.kept()), ("Terminal, Find, Settings, Files, Notes, Public folder".into(), Some("terminal find settings files notes")));
        assert!(t.said("shelf: keeps terminal find settings files notes") && !t.said("shelf: Files"), "{:?}", t.d.trace);
        // Escape puts it back, and letting go then does nothing.
        t.take(t.at("Notes"), t.at("Terminal"));
        assert_eq!(t.on(), "Notes, Terminal, Find, Settings, Files, Public folder");
        t.key(Key::Escape);
        assert_eq!(t.on(), "Terminal, Find, Settings, Files, Notes, Public folder");
        t.ev(Event::Button(false));
        assert_eq!((t.kept(), t.d.focused()), (Some("terminal find settings files notes"), None));
        // Beyond the last it is the last, and the public folder stays behind it.
        let end = t.at("Public folder");
        t.take(t.at("Terminal"), end);
        t.ev(Event::Button(false));
        assert_eq!(t.on(), "Find, Settings, Files, Notes, Terminal, Public folder");
        t.take(end, t.at("Find"));
        t.ev(Event::Button(false));
        assert_eq!(t.on(), "Find, Settings, Files, Notes, Terminal, Public folder");
        // Off the shelf it goes, and back on it comes back.
        let (at, off) = (t.at("Files"), (640, 300));
        t.take(at, off);
        assert_eq!(t.on(), "Find, Settings, Notes, Terminal, Public folder");
        t.go(at);
        assert_eq!(t.on(), "Find, Settings, Files, Notes, Terminal, Public folder");
        t.ev(Event::Button(false));
        assert!(t.said("shelf: as it was"));
        t.take(at, off);
        t.ev(Event::Button(false));
        assert_eq!((t.on(), t.kept()), ("Find, Settings, Notes, Terminal, Public folder".into(), Some("find settings notes terminal")));
        // Without moving it is a click, when the button comes up.
        t.to("Settings");
        t.ev(Event::Button(true));
        assert_eq!(t.d.focused(), None);
        t.ev(Event::Button(false));
        assert_eq!(t.d.focused(), Some(App::Settings));
    }
}

/// How wide the red of Paint's icon is on the shelf now, and where its middle is.
fn red(t: &T) -> (usize, usize) {
    let is = |c: u32| c >> 16 & 255 > 180 && c >> 8 & 255 < 80 && c & 255 < 80;
    let all: Vec<usize> = (0..1280).filter(|x| (732..776).any(|y| is(t.d.back().px[y * 1280 + x]))).collect();
    if all.is_empty() { (0, 0) } else { (all[all.len() - 1] - all[0] + 1, (all[all.len() - 1] + all[0]) / 2) }
}

#[test]
fn icons_glide_to_their_places() {
    for rtl in [false, true] {
        let mut t = T::new();
        t.d.locale.rtl = rtl;
        t.d.set_theme(false);
        t.d.set_effect("windows", true);
        t.draw();
        let mut now = 5000;
        // Frames until nothing is due any more.
        let run = |t: &mut T, now: &mut u64| {
            let mut all = 0;
            loop {
                *now += 16;
                t.d.tick(*now, &mut t.p);
                if t.d.next_wake() > *now + 16 || all > 60 { t.draw(); return all; }
                t.draw();
                all += 1;
            }
        };
        run(&mut t, &mut now);
        t.d.trace.clear();
        // One is let go two places further. For the pointer and the reader it is there at once.
        let (from, to) = (t.at("Files"), t.at("Find"));
        t.take(from, to);
        assert_eq!(t.on(), "Terminal, Find, Files, Settings, Notes, Public folder");
        assert!(run(&mut t, &mut now) >= 8);
        t.d.trace.clear();
        t.ev(Event::Button(false));
        assert_eq!(t.at("Files"), to);
        run(&mut t, &mut now);
        assert!(t.d.trace.iter().any(|l| l.starts_with("shelf: in place after ")), "{:?}", t.d.trace);
        // One that comes grows, and the others make room.
        t.window(7, "paint", "Paint");
        t.draw();
        let mut wide = vec![red(&t).0];
        loop {
            now += 16;
            t.d.tick(now, &mut t.p);
            t.draw();
            wide.push(red(&t).0);
            if t.d.next_wake() > now + 16 { break; }
        }
        let (full, place) = (red(&t).0, t.at("Paint").0 as usize);
        assert!(wide.len() > 8 && wide[0] == 0 && wide[3] > 0 && wide.iter().any(|&w| w > full) && full > 20, "{wide:?}");
        assert!(red(&t).1.abs_diff(place) <= 1, "{} {place}", red(&t).1);
        // It goes to another place in steps as well, and is there at once for the pointer: a click there is one on it.
        t.click("Settings");
        run(&mut t, &mut now);
        let was = red(&t).1;
        t.take(t.at("Files"), (640, 300));
        t.ev(Event::Button(false));
        assert_eq!(t.on(), "Terminal, Find, Settings., Notes, Paint., Public folder");
        let (on_the_way, to) = (red(&t).1, t.at("Paint").0 as usize);
        assert!(was.abs_diff(to) > 20 && on_the_way.abs_diff(was) < 4, "{was} {on_the_way} {to}");
        t.click("Paint");
        assert_eq!(t.d.focused(), Some(App::Client(0)));
        run(&mut t, &mut now);
        assert!(red(&t).1.abs_diff(to) <= 1, "{} {to}", red(&t).1);
        // One that goes shrinks.
        t.d.surface_gone(7);
        t.draw();
        let first = red(&t).0;
        now += 16; t.d.tick(now, &mut t.p); t.draw();
        now += 48; t.d.tick(now, &mut t.p); t.draw();
        let later = red(&t).0;
        now += 600; t.d.tick(now, &mut t.p); t.draw();
        assert!(first + 2 >= full && later < full && later > 0 && red(&t).0 == 0, "{full} {first} {later} {}", red(&t).0);
        // Without movements it is there with the next frame.
        t.d.set_effect("windows", false);
        t.window(8, "paint", "Paint");
        t.draw();
        assert_eq!(red(&t).0, full);
    }
}

#[test]
fn what_is_open_is_kept_by_dragging_it() {
    let mut t = T::new();
    t.window(7, "paint", "sea.png");
    t.window(9, "", "Demo");
    assert_eq!(t.on(), "Files, Terminal, Find, Settings, Notes, Paint., Demo., Public folder");
    // Among what is only open it goes nowhere.
    t.take(t.at("Paint"), t.at("Demo"));
    t.ev(Event::Button(false));
    assert_eq!((t.on(), t.kept()), ("Files, Terminal, Find, Settings, Notes, Paint., Demo., Public folder".into(), None));
    t.take(t.at("Paint"), t.at("Terminal"));
    t.ev(Event::Button(false));
    assert_eq!((t.on(), t.kept()), ("Files, Paint., Terminal, Find, Settings, Notes, Demo., Public folder".into(), Some("files app/paint terminal find settings notes")));
    // A window of no app can't be kept.
    t.take(t.at("Demo"), t.at("Files"));
    t.ev(Event::Button(false));
    assert_eq!(t.kept(), Some("files app/paint terminal find settings notes"));
    // Taken off, it is there as long as it is open.
    t.take(t.at("Paint"), (200, 200));
    t.ev(Event::Button(false));
    assert_eq!((t.on(), t.kept()), ("Files, Terminal, Find, Settings, Notes, Paint., Demo., Public folder".into(), Some("files terminal find settings notes")));
    // Somebody else's turn while an icon is in the hand: nothing of it is theirs, and it is not kept.
    t.take(t.at("Files"), (200, 200));
    t.sign_in("bob");
    assert_eq!((t.on().starts_with("Files, Terminal"), t.kept()), (true, None));
    t.ev(Event::Button(false));
    assert_eq!(t.kept(), None);
    t.sign_in("alice");
    assert_eq!(t.kept(), Some("files terminal find settings notes"));
}

#[test]
fn files_are_let_go_on_what_opens_them() {
    let mut t = T::new();
    t.p.files = vec!["a letter.txt", "sea.pnt", "sky.pnt", "song.mp3", "Trip/"];
    t.p.apps[0].opens = vec!["pnt".into()];
    t.p.kept.insert(("alice", "shelf".into()), "files terminal notes app/paint app/tunes player settings".into());
    t.sign_in("alice");
    t.d.navigate("/home/alice", &mut t.p);
    t.d.ensure_open(App::Files, &mut t.p);
    t.draw();
    t.p.asked.clear();
    let drag = |t: &mut T, file: &str, to: &str| { let (from, to) = (t.file(file), t.at(to)); t.take(from, to); t.ev(Event::Button(false)); };
    // Only what says that it opens such files gets one.
    drag(&mut t, "sea.pnt", "Tunes");
    drag(&mut t, "a letter.txt", "Paint");
    drag(&mut t, "Trip", "Paint");
    drag(&mut t, "song.mp3", "Settings");
    assert!(t.p.asked.is_empty(), "{:?}", t.p.asked);
    drag(&mut t, "sea.pnt", "Paint");
    assert_eq!(t.p.asked, ["paint /home/alice/sea.pnt"]);
    assert!(t.said("drop: 1 file(s) on app/paint on the shelf"));
    // Several at once.
    t.go(t.file("sky.pnt"));
    t.ev(Event::With { ctrl: true, shift: false });
    t.ev(Event::Button(true));
    t.ev(Event::Button(false));
    drag(&mut t, "sea.pnt", "Paint");
    assert_eq!(t.p.asked[1..], ["paint /home/alice/sea.pnt", "paint /home/alice/sky.pnt"]);
    // The desktop's own.
    drag(&mut t, "a letter.txt", "Notes");
    assert_eq!((t.d.focused(), t.d.notes.path.as_str()), (Some(App::Notes), "/home/alice/a letter.txt"));
    t.d.close(App::Notes);
    drag(&mut t, "song.mp3", "Player");
    assert_eq!(t.d.focused(), Some(App::Player));
    t.d.close(App::Player);
    drag(&mut t, "a letter.txt", "Terminal");
    assert_eq!((t.d.focused(), t.d.term.input.as_str()), (Some(App::Terminal), "\"/home/alice/a letter.txt\" "));
}

#[test]
fn a_window_comes_to_what_rests_on_its_icon() {
    let mut t = T::new();
    t.p.files = vec!["sea.pnt"];
    t.window(7, "paint", "sky.pnt");
    t.d.navigate("/home/alice", &mut t.p);
    t.d.ensure_open(App::Files, &mut t.p);
    t.draw();
    t.d.tick(5_000, &mut t.p);
    t.take(t.file("sea.pnt"), t.at("Paint"));
    assert_eq!((t.d.focused(), t.d.next_wake().min(5_700)), (Some(App::Files), 5_700));
    t.d.tick(5_699, &mut t.p);
    assert_eq!(t.d.focused(), Some(App::Files));
    t.d.tick(5_700, &mut t.p);
    t.draw();
    assert!(matches!(t.d.focused(), Some(App::Client(_))) && t.said("shelf: app/paint comes to the front for what is held"), "{:?}", t.d.trace);
    // Once, and what is held can be let go in the window.
    assert!(t.d.next_wake() > 5_700);
    let r = t.d.wins.last().unwrap().r;
    t.go(middle(r));
    t.ev(Event::Button(false));
    assert!(t.d.trace.iter().any(|l| l.starts_with("drop: sea.pnt on app window \"sky.pnt\"")), "{:?}", t.d.trace);
}

#[test]
fn a_program_that_starts_has_a_light() {
    let mut t = T::new();
    let value = |t: &T, n: &str| t.shelf().children.iter().find(|c| c.name == n).map(|c| c.value.clone());
    t.p.kept.insert(("alice", "shelf".into()), "files app/paint".into());
    t.sign_in("alice");
    let now = 30_000;
    t.d.tick(now, &mut t.p);
    t.click("Paint");
    assert_eq!(value(&t, "Paint").as_deref(), Some("starting"));
    let still = t.d.back().px.clone();
    let wake = t.d.next_wake();
    assert!(wake > now && wake <= now + 100, "{wake}");
    t.d.tick(wake, &mut t.p);
    t.draw();
    assert!(t.d.back().px != still, "the light does not move");
    // Its window comes.
    t.window(7, "paint", "sea.png");
    assert_eq!(value(&t, "Paint").as_deref(), Some("running"));
    assert!(t.d.next_wake() > wake + 100);
    // One that is not kept is there while it starts, and goes when no window comes.
    t.d.open_file("/home/alice/letter.zip", &mut t.p);
    assert_eq!(value(&t, "Tunes"), None);
    t.d.set_effect("animations", false);
    t.p.apps[1].opens = vec!["zip".into()];
    t.d.tick(40_000, &mut t.p);
    t.d.open_file("/home/alice/letter.zip", &mut t.p);
    t.draw();
    assert_eq!(value(&t, "Tunes").as_deref(), Some("starting"));
    // (Without movement nothing wakes for it before it is given up.)
    let wake = t.d.next_wake();
    assert!(wake > 40_100, "{wake}");
    t.d.tick(52_000, &mut t.p);
    t.draw();
    assert_eq!(value(&t, "Tunes"), None);
    // One that does not start has none.
    t.p.apps.retain(|a| a.name != "paint");
    t.d.surface_gone(7);
    t.click("Paint");
    assert_eq!(value(&t, "Paint"), None);
}

/// Who asks for something is seen by its icon, also when it has no window yet; and when that changes, the question shows it.
#[test]
fn a_question_has_the_icon_of_who_asks() {
    let mut t = T::new();
    t.p.question = Some(PromptReq { app: "paint".into(), perm: 1, what: "/home/alice/x".into() });
    t.d.tick(2_000, &mut t.p);
    t.draw();
    let reds = |t: &T| t.d.back().px.iter().filter(|p| (*p >> 16 & 255) > 120 && (*p >> 8 & 255) < 60 && (*p & 255) < 60).count();
    let red = reds(&t);
    assert!(red > 100, "{red}");
    t.p.apps[0].icon = BLUE.into();
    t.window(7, "paint", "sea.png");
    assert!(reds(&t) < red / 10, "{}", reds(&t));
    // One nobody has met is met while the question is there.
    t.p.question = Some(PromptReq { app: "sketch".into(), perm: 1, what: "/home/alice/x".into() });
    t.key(Key::Escape);
    t.p.question = Some(PromptReq { app: "sketch".into(), perm: 1, what: "/home/alice/x".into() });
    t.d.tick(3_000, &mut t.p);
    t.draw();
    t.p.apps.push(face("sketch", "Sketch", RED));
    t.window(8, "sketch", "Sketch");
    assert!(reds(&t) > 100);
}


#[test]
fn grouped_windows_have_an_accessible_count_and_one_shelf_icon() {
    let mut t = T::new();
    for id in 20..26 { t.window(id, "paint", "same title"); }
    t.window(26, "tunes", "same title");
    let count = |t: &T| {
        let nodes = t.shelf().children;
        let mut paint = nodes.iter().filter(|n| n.name == "Paint");
        let value = paint.next().expect("Paint").value.clone();
        assert!(paint.next().is_none());
        assert_eq!(nodes.iter().filter(|n| n.name == "Tunes").count(), 1);
        value
    };
    assert_eq!(count(&t), "running: 6");
    t.click("Paint");
    t.key(Key::Place(aurora_gfx::desktop::Way::Down));
    assert_eq!(count(&t), "running: 6");
    for id in 20..25 { t.d.surface_gone(id); }
    t.draw();
    assert_eq!(count(&t), "running");
    t.d.surface_gone(25);
    t.draw();
    assert!(!t.shelf().children.iter().any(|n| n.name == "Paint"));
}
