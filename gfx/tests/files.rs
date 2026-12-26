//! Files makes folders and gives names, copies, moves and deletes: by menu, by key and by dragging, says how far it is and
//! how it went, and never does what cannot be undone without asking.
mod common;
use aurora_gfx::a11y::Role;
use aurora_gfx::filesheet::{self, Stop};
use aurora_gfx::provider::{FileDo, FileWork, Found, Item, Provider, Run, Vol};
use aurora_gfx::theme::RAIL_W;
use aurora_gfx::{apps, App, Desktop, Event, Key};
use std::collections::BTreeMap;

/// A small file system. Work on names with "big" in them goes on for some questions about it.
struct Disk { all: BTreeMap<String, bool>, late: Option<(FileDo, String, String)>, left: usize, stopped: bool, fails: &'static str }
impl Disk {
    fn new() -> Disk {
        let all = ["/", "/home", "/home/alice", "/home/alice/Documents", "/home/alice/Trip", "/home/alice/Trip/in", "/media", "/media/stick"].map(|d| (d.to_string(), true)).into_iter()
            .chain(["/home/alice/letter.txt", "/home/alice/big.bin", "/home/alice/Trip/a.txt"].map(|f| (f.to_string(), false))).collect();
        Disk { all, late: None, left: 0, stopped: false, fails: "" }
    }
    fn has(&self, p: &str) -> bool { self.all.contains_key(p) }
    fn done(&mut self, what: FileDo, from: &str, to: &str) {
        let under: Vec<(String, bool)> = self.all.iter().filter(|(p, _)| *p == from || p.starts_with(&format!("{from}/"))).map(|(p, d)| (p.clone(), *d)).collect();
        for (p, d) in under {
            if what != FileDo::Remove { self.all.insert(format!("{to}{}", &p[from.len()..]), d); }
            if what != FileDo::Copy { self.all.remove(&p); }
        }
    }
}
impl Provider for Disk {
    fn user_name(&self) -> String { "alice".into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { "/home/alice".into() }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, at: &str) -> Result<Vec<Item>, String> {
        if !self.has(at) { return Err("not found".into()); }
        let base = format!("{}/", at.trim_end_matches('/'));
        Ok(self.all.iter().filter_map(|(p, d)| p.strip_prefix(&base).filter(|n| !n.is_empty() && !n.contains('/')).map(|n| Item { name: n.into(), folder: *d, public: false, size: 10, encrypted: true, system: false })).collect())
    }
    fn read_text(&mut self, _: &str) -> Result<String, String> { Err("no".into()) }
    fn is_dir(&mut self, p: &str) -> Option<bool> { self.all.get(p).copied() }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, _: &str) -> Run { Run::default() }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
    fn volumes(&mut self) -> Vec<Vol> { [("Aurora Disk", "/"), ("Stick", "/media/stick")].map(|(n, p)| Vol { name: n.into(), path: p.into(), fs: "FAT32".into(), read_only: false, shared: false }).into() }
    fn file_do(&mut self, what: FileDo, path: &str, to: &str) -> Result<bool, String> {
        if what == FileDo::Folder { return if self.has(path) { Err("already exists".into()) } else { self.all.insert(path.into(), true); Ok(false) }; }
        if matches!(what, FileDo::Copy | FileDo::Move) && self.has(to) && path.to_lowercase() != to.to_lowercase() { return Err("there is something with that name already".into()); }
        if !path.contains("big") { self.done(what, path, to); return Ok(false); }
        self.late = Some((what, path.into(), to.into()));
        self.left = 3;
        Ok(true)
    }
    fn file_work(&mut self) -> Result<Option<FileWork>, String> {
        if self.stopped { self.stopped = false; self.late = None; return Err("stopped".into()); }
        if self.left > 0 { self.left -= 1; return Ok(Some(FileWork { files: 0, bytes: (2 - self.left as u64) << 20, of: 4 << 20, at: "big.bin".into() })); }
        let Some((w, a, b)) = self.late.take() else { return Ok(None) };
        if !self.fails.is_empty() { return Err(self.fails.into()); }
        self.done(w, &a, &b);
        Ok(None)
    }
    fn file_stop(&mut self) { self.stopped = true; }
}

struct T { d: Desktop, p: Disk, now: u64 }
impl T {
    fn new() -> T {
        let mut p = Disk::new();
        let mut d = Desktop::new(1280, 800, common::fonts(), &mut p, Vec::new(), "08:30".into());
        d.tick(1000, &mut p);
        d.navigate("/home/alice", &mut p);
        d.ensure_open(App::Files, &mut p);
        T { d, p, now: 1000 }
    }
    fn key(&mut self, k: Key) { self.d.handle(Event::Key(k), &mut self.p); self.d.render(); }
    fn typed(&mut self, t: &str) { for c in t.chars() { self.key(Key::Char(c)); } }
    fn tick(&mut self) { self.now += 400; self.d.tick(self.now, &mut self.p); }
    fn choose(&mut self, name: &str) { self.d.files.sel = self.d.files.items.iter().position(|i| i.name == name); assert!(self.d.files.sel.is_some(), "{name}"); }
    fn chosen(&self) -> &str { self.d.files.sel.map_or("", |i| self.d.files.items[i].name.as_str()) }
    fn at(&mut self, x: f32, y: f32) { self.d.handle(Event::Pointer { x: x as i32, y: y as i32 }, &mut self.p); }
    fn button(&mut self, down: bool) { self.d.handle(Event::Button(down), &mut self.p); }
    fn click(&mut self, x: f32, y: f32) { self.at(x, y); self.button(true); self.button(false); }
    fn window(&self) -> aurora_gfx::desktop::Rect { self.d.wins.iter().find(|w| w.app == App::Files).unwrap().r }
    /// Where an item is on the screen.
    fn spot(&self, name: &str) -> (f32, f32) {
        let (r, f) = (self.window(), &self.d.files);
        let g = apps::files_layout(&f.items, r.w, r.h, f.scroll);
        let s = g.slots.iter().find(|s| f.items[s.item].name == name).unwrap();
        (r.x + s.x + s.w * 0.5, r.y + s.y + s.h * 0.5)
    }
    fn toast(&self) -> String { self.d.toast.as_ref().map(|t| format!("{}: {}", t.title, t.body)).unwrap_or_default() }
}

#[test]
fn folders_and_names() {
    let mut t = T::new();
    t.key(Key::Ctrl('n'));
    let tree = t.d.a11y_tree();
    assert_eq!((tree.count_focused(), tree.focused().unwrap().role, tree.focused().unwrap().value.as_str()), (1, Role::TextField, "New Folder"));
    // The name offered is replaced by what is typed. What cannot be is said, and the name stays to be changed.
    t.typed("a/b");
    t.key(Key::Enter);
    assert_eq!(t.d.asking.as_ref().unwrap().msg, "That can’t be a name.");
    t.key(Key::Backspace);
    t.key(Key::Backspace);
    t.key(Key::Backspace);
    t.key(Key::Enter);
    assert_eq!(t.d.asking.as_ref().unwrap().msg, "Type a name first.");
    t.typed("Trip");
    t.key(Key::Enter);
    assert_eq!(t.d.asking.as_ref().unwrap().msg, "already exists");
    t.typed("s");
    t.key(Key::Enter);
    assert!(t.d.asking.is_none() && t.p.has("/home/alice/Trips") && t.chosen() == "Trips");
    // The next one offered is free.
    for name in ["New Folder", "New Folder copy"] { t.key(Key::Ctrl('n')); assert_eq!(t.d.asking.as_ref().unwrap().name, name); t.key(Key::Enter); assert!(t.p.has(&format!("/home/alice/{name}"))); }
    // Another name: of a file the ending stays; Escape leaves all as it was.
    t.choose("letter.txt");
    t.key(Key::Rename);
    t.typed("Brief");
    t.key(Key::Escape);
    assert!(t.d.asking.is_none() && t.p.has("/home/alice/letter.txt"));
    t.key(Key::Rename);
    t.typed("Brief");
    t.key(Key::Enter);
    assert!(t.p.has("/home/alice/Brief.txt") && !t.p.has("/home/alice/letter.txt") && t.chosen() == "Brief.txt");
    // A letter goes to the next that begins with it.
    t.typed("t");
    assert_eq!(t.chosen(), "Trip");
    t.typed("t");
    assert_eq!(t.chosen(), "Trips");
    // While the sheet is up nothing reaches what is behind it, and what covers the screen also covers it.
    t.key(Key::Rename);
    let (x, y) = t.spot("Documents");
    t.click(x, y);
    assert!(t.d.asking.is_some() && t.chosen() == "Trips");
    t.key(Key::Lock);
    assert!(t.d.asking.is_none() && t.d.locked.is_some());
}

#[test]
fn nothing_is_deleted_without_asking() {
    let mut t = T::new();
    t.key(Key::Delete);
    assert!(t.d.asking.is_none(), "nothing is chosen");
    t.choose("Trip");
    t.key(Key::Delete);
    assert!(t.d.a11y_tree().children.last().unwrap().name.contains("“Trip” and everything in it? This can’t be undone."));
    // One key more does nothing yet.
    t.key(Key::Enter);
    assert!(t.d.asking.is_none() && t.p.has("/home/alice/Trip"));
    t.key(Key::Delete);
    t.key(Key::Tab);
    assert_eq!(t.d.asking.as_ref().unwrap().at, Stop::Go);
    t.key(Key::Enter);
    assert!(!t.p.has("/home/alice/Trip") && !t.p.has("/home/alice/Trip/a.txt") && t.d.files.sel.is_none() && t.d.files.items.iter().all(|i| i.name != "Trip"));
    // By pointer.
    t.choose("letter.txt");
    t.key(Key::Delete);
    let (_, go) = filesheet::buttons(1280.0, 800.0);
    t.click(go.x + 20.0, go.y + 10.0);
    assert!(!t.p.has("/home/alice/letter.txt"));
}

#[test]
fn copies_and_moves_go_on_beside_the_desktop() {
    let mut t = T::new();
    // Beside itself under a free name.
    t.choose("letter.txt");
    t.key(Key::Ctrl('c'));
    t.key(Key::Ctrl('v'));
    t.key(Key::Ctrl('v'));
    assert!(t.p.has("/home/alice/letter copy.txt") && t.p.has("/home/alice/letter copy 2.txt") && t.chosen() == "letter copy 2.txt");
    // A folder does not go into itself.
    t.choose("Trip");
    t.key(Key::Ctrl('c'));
    t.d.navigate("/home/alice/Trip/in", &mut t.p);
    t.key(Key::Ctrl('v'));
    assert_eq!(t.toast(), "Not copied: A folder can’t go into itself.");
    // Cut: shown as on its way, moved once, and nothing is left to paste.
    t.d.navigate("/home/alice", &mut t.p);
    t.choose("letter.txt");
    t.key(Key::Ctrl('x'));
    assert_eq!(t.d.files.cut.as_deref(), Some("/home/alice/letter.txt"));
    t.d.navigate("/home/alice/Documents", &mut t.p);
    t.key(Key::Ctrl('v'));
    assert!(t.p.has("/home/alice/Documents/letter.txt") && !t.p.has("/home/alice/letter.txt") && t.d.files.cut.is_none() && t.chosen() == "letter.txt");
    t.key(Key::Ctrl('v'));
    assert_eq!(t.p.all.keys().filter(|p| p.starts_with("/home/alice/Documents/")).count(), 1);
    // One that takes long: how far it is, and what else is done meanwhile.
    t.d.navigate("/home/alice", &mut t.p);
    t.choose("big.bin");
    t.key(Key::Ctrl('c'));
    t.d.navigate("/media/stick", &mut t.p);
    t.key(Key::Ctrl('v'));
    let work = |t: &T| t.d.files.work.as_ref().map(|k| (k.text.clone(), k.how.clone(), k.part));
    assert_eq!(work(&t), Some(("Copying big.bin".into(), String::new(), None)));
    assert!(t.d.next_wake() <= t.now + 300);
    t.tick();
    t.tick();
    assert_eq!(work(&t), Some(("Copying big.bin".into(), "1.0 MB / 4.0 MB".into(), Some(0.25))));
    t.key(Key::Ctrl('n'));
    t.key(Key::Enter);
    assert!(t.p.has("/media/stick/New Folder") && t.d.files.work.is_some());
    t.tick();
    t.tick();
    assert!(t.d.files.work.is_none() && t.p.has("/media/stick/big.bin") && t.chosen() == "big.bin");
    // The person is elsewhere when the next one is done: it is said.
    t.d.toast = None;
    t.key(Key::Ctrl('v'));
    t.d.ensure_open(App::Terminal, &mut t.p);
    for _ in 0..4 { t.tick(); }
    assert!(t.p.has("/media/stick/big copy.bin") && t.toast() == "Copied: big.bin", "{}", t.toast());
    // One that fails says why, and one that the person stops says nothing.
    t.d.ensure_open(App::Files, &mut t.p);
    t.p.fails = "disk is full";
    t.key(Key::Ctrl('v'));
    for _ in 0..4 { t.tick(); }
    assert_eq!(t.toast(), "Not copied: disk is full");
    t.d.toast = None;
    t.key(Key::Ctrl('v'));
    let (r, s) = (t.window(), apps::files_stop(t.window().w, t.window().h));
    t.click(r.x + s.x + 10.0, r.y + s.y + 10.0);
    assert!(t.d.files.work.as_ref().unwrap().stopping && t.p.stopped);
    t.tick();
    assert!(t.d.files.work.is_none() && t.d.toast.is_none() && t.d.trace.iter().any(|l| l == "files: copy big.bin: stopped"));
    // It is one clipboard: text that is copied takes the place of the file.
    t.p.fails = "";
    t.d.access_command("text", "100");
    let id = 9;
    t.d.surface_new(id, 200, 100, "Pad");
    assert!(t.d.clip_set(id, "words".into()).starts_with("ok"));
    t.d.ensure_open(App::Files, &mut t.p);
    let n = t.p.all.len();
    t.key(Key::Ctrl('v'));
    assert!(t.d.files.work.is_none() && t.p.all.len() == n);
}

#[test]
fn dragged_onto_a_folder_or_a_place() {
    let mut t = T::new();
    let drag = |t: &mut T, from: (f32, f32), to: (f32, f32)| {
        t.at(from.0, from.1);
        t.button(true);
        t.at(to.0, to.1);
        t.d.render();
        let over = t.d.files.over;
        t.button(false);
        t.d.render();
        assert!(t.d.files.over.is_none());
        over
    };
    let (letter, docs) = (t.spot("letter.txt"), t.spot("Documents"));
    assert!(drag(&mut t, letter, docs).is_some());
    assert!(t.p.has("/home/alice/Documents/letter.txt") && !t.p.has("/home/alice/letter.txt") && t.toast() == "Moved: letter.txt");
    // Onto another volume it is copied.
    let (r, trip) = (t.window(), t.spot("Trip"));
    let row = apps::rail_rows(&t.d.files.devices, r.h).into_iter().find(|r| r.path == "/media/stick").unwrap().rect();
    assert!(row.x < RAIL_W && drag(&mut t, trip, (r.x + row.x + 20.0, r.y + row.y + 5.0)).is_some());
    assert!(t.p.has("/media/stick/Trip/a.txt") && t.p.has("/home/alice/Trip/a.txt") && t.toast() == "Copied: Trip");
    // Beside the folders, or onto itself, it stays where it is.
    let (trip, big) = (t.spot("Trip"), t.spot("big.bin"));
    let n = t.p.all.len();
    assert!(drag(&mut t, big, (big.0 - 60.0, big.1)).is_none());
    t.d.files.sel = None;
    drag(&mut t, trip, (trip.0 + 20.0, trip.1));
    t.d.files.sel = None;
    let out = (r.x + r.w - 30.0, r.y + r.h + 60.0);
    drag(&mut t, big, out);
    assert_eq!(t.p.all.len(), n);
    // What has the name already is not overwritten.
    t.p.all.insert("/home/alice/Documents/big.bin".into(), false);
    t.d.files.sel = None;
    let docs = t.spot("Documents");
    drag(&mut t, big, docs);
    assert_eq!(t.toast(), "Not moved: there is something with that name already");
}
