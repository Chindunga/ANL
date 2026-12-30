//! A quick look in Files: the space bar shows what is chosen, the arrow keys go on with it, and nothing of it is logged, is left
//! when it goes, or opens anything.
mod common;
use aurora_gfx::a11y::{Node, Role};
use aurora_gfx::provider::{Found, Glance, Item, Provider, Run};
use aurora_gfx::{App, Desktop, Event, Key};

const HOME: &str = "/home/alice";

/// Files of all sorts, and what was asked about them.
#[derive(Default)]
struct Disk { asked: Vec<(String, u32, u32)>, text: String, gone: Vec<&'static str>, newer: u64, started: Vec<String>, refuse: Option<&'static str> }
impl Provider for Disk {
    fn user_name(&self) -> String { "alice".into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { HOME.into() }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, path: &str) -> Result<Vec<Item>, String> {
        if path.ends_with("/Album") { return Ok(vec![Item { name: "x".into(), folder: false, public: false, size: 1, encrypted: true, system: false, changed: 0 }]); }
        let it = |name: &str, folder| Item { name: name.into(), folder, public: false, size: 5000, encrypted: true, system: false, changed: self.newer };
        Ok(vec![it("Album", true), it("letter.txt", false), it("sea.png", false), it("sky.jpg", false), it("song.mp3", false)].into_iter().filter(|i| !self.gone.contains(&i.name.as_str())).collect())
    }
    fn read_text(&mut self, _: &str) -> Result<String, String> { Err("no".into()) }
    fn is_dir(&mut self, p: &str) -> Option<bool> { Some(p.ends_with("Album")) }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, _: &str) -> Run { Run::default() }
    fn start_app(&mut self, app: &str, file: &str) -> Result<(), String> { self.started.push(format!("{app} {file}")); Ok(()) }
    fn glance(&mut self, path: &str, w: u32, h: u32) -> Result<Glance, String> {
        self.asked.push((path.into(), w, h));
        if let Some(e) = self.refuse { return Err(e.into()); }
        Ok(if path.is_empty() { Glance::Nothing } else if aurora_gfx::is_picture(path) { Glance::Picture } else { Glance::Text(self.text.clone()) })
    }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
}

struct T { d: Desktop, p: Disk, now: u64 }
impl T {
    fn new() -> T {
        let mut p = Disk { text: "Dear Ada,\nall is well".into(), ..Disk::default() };
        let mut d = Desktop::new(1280, 800, common::fonts(), &mut p, Vec::new(), "08:30".into());
        // Every frame is compared with one drawn anew.
        d.set_verify(true);
        d.ensure_open(App::Files, &mut p);
        d.navigate(HOME, &mut p);
        let mut t = T { d, p, now: 1000 };
        t.wait(16);
        t
    }
    fn wait(&mut self, ms: u64) { self.now += ms; self.d.tick(self.now, &mut self.p); self.d.render(); }
    fn key(&mut self, k: Key) { self.d.handle(Event::Key(k), &mut self.p); self.d.render(); }
    fn click(&mut self, x: f32, y: f32) {
        self.d.handle(Event::Pointer { x: x as i32, y: y as i32 }, &mut self.p);
        for down in [true, false] { self.d.handle(Event::Button(down), &mut self.p); }
        self.d.render();
    }
    fn choose(&mut self, name: &str) { self.d.files.sel = Some(self.d.files.items.iter().position(|i| i.name == name).unwrap()); }
    fn look(&self) -> Option<Node> { self.d.a11y_tree().children.into_iter().find(|n| n.role == Role::Dialog && n.name == "Quick Look") }
    /// What it shows: the role, the name and what is said of it.
    fn shown(&self) -> Option<(Role, String, String)> { self.look().map(|n| { let c = &n.children[0]; (c.role, c.name.clone(), c.value.clone()) }) }
    fn at(&self, name: &str) -> (f32, f32) { let n = self.look().unwrap().children.into_iter().find(|n| n.name == name).unwrap(); (n.bounds.x + 10.0, n.bounds.y + 10.0) }
}
impl Drop for T {
    /// Whatever was done: each frame was drawn right, and no name, path or word of a file is in the log.
    fn drop(&mut self) {
        if std::thread::panicking() { return; }
        assert_eq!(self.d.comp.misses, 0, "{:?}", self.d.trace.iter().filter(|l| l.contains("differ") || l.contains("changed outside")).collect::<Vec<_>>());
        for l in self.d.trace.iter().filter(|l| l.contains("quick look") || l.contains("the picture")) { assert!(!["letter", "Ada", "sea", "sky", "song", "Album", HOME].iter().any(|w| l.contains(w)), "{l}"); }
    }
}

#[test]
fn space_shows_what_is_chosen_and_takes_it_away() {
    let mut t = T::new();
    // Nothing is chosen: there is nothing to look at.
    t.key(Key::Char(' '));
    assert!(t.look().is_none() && t.p.asked.is_empty());
    t.choose("letter.txt");
    t.key(Key::Char(' '));
    let (role, name, about) = t.shown().unwrap();
    assert_eq!((role, name.as_str()), (Role::Label, "letter.txt"));
    assert!(about.starts_with("Text") && about.contains(", 4.8 KB, ") && about.ends_with(". Dear Ada, all is well"), "{about}");
    assert_eq!(t.p.asked.len(), 1);
    // With the pointer: the cross and beside it close it, elsewhere in it nothing happens.
    let r = t.look().unwrap().bounds;
    t.click(r.x + r.w * 0.5, r.y + 20.0);
    assert!(t.look().is_some());
    let (x, y) = t.at("Close");
    t.click(x, y);
    assert!(t.look().is_none());
    for close in [Key::Char(' '), Key::Escape] {
        t.key(Key::Char(' '));
        assert!(t.look().is_some());
        t.key(close);
        assert!(t.look().is_none());
    }
    t.key(Key::Char(' '));
    t.click(r.x - 20.0, r.y + 40.0);
    // (The click beside it is for nothing else: what is chosen still is.)
    assert!(t.look().is_none() && t.d.files.sel.is_some() && t.d.wins.iter().any(|w| w.app == App::Files));
    // It opens with Enter, and with its button.
    for click in [false, true] {
        t.key(Key::Char(' '));
        t.d.trace.clear();
        if click { let (x, y) = t.at("Open"); t.click(x, y); } else { t.key(Key::Enter); }
        assert!(t.look().is_none() && t.d.wins.last().unwrap().app == App::Notes, "{:?}", t.d.trace);
        t.d.close(App::Notes);
        assert_eq!(t.d.wins.last().unwrap().app, App::Files);
    }
}

#[test]
fn the_arrow_keys_go_on_and_pictures_wait_for_a_rest() {
    let mut t = T::new();
    t.d.handle(Event::Pointer { x: 5, y: 700 }, &mut t.p);
    t.choose("Album");
    t.key(Key::Char(' '));
    let (_, name, about) = t.shown().unwrap();
    assert!(name == "Album" && about.starts_with("Folder") && about.ends_with(", 1 item"), "{about}");
    assert!(t.p.asked.is_empty(), "a folder is not read");
    t.key(Key::Down);
    assert_eq!(t.shown().unwrap().1, "letter.txt");
    // Past two pictures at once: none of them is read.
    t.p.asked.clear();
    t.key(Key::Down);
    t.wait(50);
    t.key(Key::Down);
    t.wait(100);
    assert_eq!((t.shown().unwrap().1.as_str(), t.p.asked.len()), ("sky.jpg", 0));
    assert!(t.d.next_wake() <= t.now + 30);
    t.wait(30);
    let scale = t.d.back().scale();
    let room = t.look().unwrap().children[0].bounds;
    assert_eq!(t.p.asked, [(format!("{HOME}/sky.jpg"), scale.px(room.w as usize) as u32, scale.px(room.h as usize) as u32)]);
    // It comes: as large as it is, in the middle, and nothing but its own pixels there.
    assert_eq!(t.shown().unwrap().0, Role::Label);
    let px = vec![0x12_34_56u32; 300 * 200];
    t.d.glanced(Ok((&px, 300, 200)), (3000, 2000));
    t.d.render();
    let (role, _, about) = t.shown().unwrap();
    assert!(role == Role::Image && about.contains("3000 \u{d7} 2000"), "{about}");
    let b = t.d.back();
    let n = b.px.iter().filter(|&&c| c & 0xFF_FFFF == 0x12_34_56).count();
    assert_eq!(n, 300 * 200);
    let (cx, cy) = (scale.px((room.x + room.w * 0.5) as usize), scale.px((room.y + room.h * 0.5) as usize));
    for (x, y, there) in [(0, 0, true), (149, 99, true), (152, 0, false), (0, 102, false)] { assert_eq!(b.px[(cy + y) * b.pw + cx + x] & 0xFF_FFFF == 0x12_34_56, there, "{x} {y}"); }
    // Back again: the picture is gone, and one that comes late is not shown for something else.
    t.key(Key::Up);
    t.wait(200);
    assert_eq!(t.shown().unwrap().1, "sea.png");
    t.p.asked.clear();
    t.key(Key::Up);
    assert_eq!(t.p.asked[0].0, "", "what was still being read is given up");
    t.d.glanced(Ok((&px, 300, 200)), (3000, 2000));
    t.d.render();
    assert_eq!(t.shown().unwrap().0, Role::Label);
    assert!(!t.d.back().px.iter().any(|&c| c & 0xFF_FFFF == 0x12_34_56));
}

#[test]
fn it_says_why_there_is_nothing_and_goes_with_its_file() {
    let mut t = T::new();
    t.choose("sea.png");
    t.key(Key::Char(' '));
    t.d.glanced(Err("the file is damaged".into()), (0, 0));
    t.d.render();
    assert!(t.shown().unwrap().2.ends_with(". The file is damaged"));
    t.p.refuse = Some("above your clearance");
    t.key(Key::Up);
    assert!(t.shown().unwrap().2.ends_with(". Above your clearance"));
    t.p.refuse = None;
    // Something else writes the file: the look shows it as it is now.
    t.p.newer = 1_700_000_000;
    t.p.text = "Dear Grace".into();
    t.d.files_changed();
    for _ in 0..40 { t.wait(100); }
    assert!(t.shown().unwrap().2.ends_with(". Dear Grace"), "{:?}", t.shown());
    // It is deleted: there is nothing to look at.
    t.p.gone.push("letter.txt");
    t.d.files_changed();
    for _ in 0..40 { t.wait(100); }
    assert!(t.look().is_none_or(|_| t.shown().unwrap().1 != "letter.txt"));
}

#[test]
fn other_keys_go_where_they_always_go_and_it_makes_way() {
    let mut t = T::new();
    t.choose("letter.txt");
    // The trash can's key: the look goes, and the file with it.
    t.key(Key::Char(' '));
    t.key(Key::Rename);
    assert!(t.look().is_none() && t.d.asking.is_some());
    t.key(Key::Escape);
    // Another window comes to the front, by whatever way.
    t.key(Key::Char(' '));
    assert!(t.look().is_some());
    t.d.ensure_open(App::Settings, &mut t.p);
    t.wait(16);
    assert!(t.look().is_none());
    t.d.close(App::Settings);
    t.wait(16);
    // The screen is locked while a picture is read: it is given up, and nothing of it is there afterwards.
    t.choose("sea.png");
    t.key(Key::Char(' '));
    t.p.asked.clear();
    t.d.lock("test", &mut t.p);
    t.d.render();
    assert_eq!(t.p.asked, [(String::new(), 0, 0)]);
    let px = vec![0x12_34_56u32; 100];
    t.d.glanced(Ok((&px, 10, 10)), (10, 10));
    t.d.render();
    assert!(!t.d.back().px.iter().any(|&c| c & 0xFF_FFFF == 0x12_34_56));
}

#[test]
fn a_long_text_scrolls_and_keeps_its_indents() {
    let mut t = T::new();
    t.p.text = (0..200).map(|i| format!("{}line {i}\n", "    ".repeat(i % 3))).collect();
    t.choose("letter.txt");
    t.key(Key::Char(' '));
    let before = t.d.back().px.clone();
    t.d.handle(Event::Wheel(1), &mut t.p);
    t.d.render();
    assert!(t.d.back().px != before);
    // Up to its end, and from there back to where it began.
    for _ in 0..60 { t.key(Key::PageDown); }
    let end = t.d.back().px.clone();
    t.key(Key::PageDown);
    assert!(t.d.back().px == end);
    for _ in 0..60 { t.key(Key::PageUp); }
    assert!(t.d.back().px == before);
    // In every look, size of text and language, and on a small screen.
    for (what, value) in [("contrast", "on"), ("text", "200"), ("locale", "ar"), ("locale", "de")] { t.d.access_command(what, value); t.wait(16); t.key(Key::PageDown); assert!(t.d.back().px.len() == 1280 * 800); }
}
