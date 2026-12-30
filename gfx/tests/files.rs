//! Files makes folders and gives names, copies, moves and deletes: by menu, by key and by dragging, says how far it is and
//! how it went, and never does what cannot be undone without asking.
mod common;
use aurora_gfx::a11y::Role;
use aurora_gfx::filesheet::{self, Stop};
use aurora_gfx::provider::{FileDo, FileWork, Found, Item, Provider, Run, Vol};
use aurora_gfx::theme::RAIL_W;
use aurora_gfx::{apps, App, Desktop, Event, Key};
use std::collections::BTreeMap;

const BIN: &str = "/home/alice/Library/Trash";

/// A small file system. Work on names with "big" in them goes on for some questions about it. Those with "system" in them are
/// not the person's.
struct Disk { all: BTreeMap<String, bool>, was: BTreeMap<String, String>, user: &'static str, late: Option<(FileDo, String, String)>, left: usize, stopped: bool, fails: &'static str, went: String, told_of: Vec<String>, reads: usize, /** Size and time of files that have one of their own. */ facts: BTreeMap<String, (u64, u64)>, kept: Vec<(String, String)> }
impl Disk {
    fn new() -> Disk {
        let all = ["/", "/home", "/home/alice", "/home/alice/Documents", "/home/alice/Trip", "/home/alice/Trip/in", "/media", "/media/stick"].map(|d| (d.to_string(), true)).into_iter()
            .chain(["/home/alice/letter.txt", "/home/alice/big.bin", "/home/alice/Trip/a.txt"].map(|f| (f.to_string(), false))).collect();
        Disk { all, was: BTreeMap::new(), user: "alice", late: None, left: 0, stopped: false, fails: "", went: String::new(), told_of: Vec::new(), reads: 0, facts: BTreeMap::new(), kept: Vec::new() }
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
    fn user_name(&self) -> String { self.user.into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { "/home/alice".into() }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, at: &str) -> Result<Vec<Item>, String> {
        if !self.has(at) { return Err("not found".into()); }
        let base = format!("{}/", at.trim_end_matches('/'));
        Ok(self.all.iter().filter_map(|(p, d)| p.strip_prefix(&base).filter(|n| !n.is_empty() && !n.contains('/')).map(|n| {
            let (size, changed) = self.facts.get(p).copied().unwrap_or((10, 0));
            Item { name: n.into(), folder: *d, public: false, size, encrypted: true, system: false, changed }
        })).collect())
    }
    fn read_text(&mut self, _: &str) -> Result<String, String> { Err("no".into()) }
    fn is_dir(&mut self, p: &str) -> Option<bool> { self.all.get(p).copied() }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, _: &str) -> Run { Run::default() }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
    fn volumes(&mut self) -> Vec<Vol> { [("Aurora Disk", "/"), ("Stick", "/media/stick")].into_iter().filter(|v| self.has(v.1)).map(|(n, p)| Vol { name: n.into(), path: p.into(), fs: "FAT32".into(), read_only: false, shared: false }).collect() }
    fn watch_files(&mut self, shown: &str, counted: &[String]) { self.reads += 1; self.told_of = [shown.to_string()].into_iter().chain(counted.iter().cloned()).collect(); }
    fn file_do(&mut self, what: FileDo, path: &str, to: &str) -> Result<bool, String> {
        if what == FileDo::Folder { return if self.has(path) { Err("already exists".into()) } else { self.all.insert(path.into(), true); Ok(false) }; }
        if matches!(what, FileDo::Copy | FileDo::Move) && self.has(to) && path.to_lowercase() != to.to_lowercase() { return Err("there is something with that name already".into()); }
        if path.contains("system") { return Err("access denied".into()); }
        if what == FileDo::Trash {
            self.all.insert("/home/alice/Library".into(), true);
            self.all.insert(BIN.into(), true);
            let name = path.rsplit('/').next().unwrap();
            let at = (1..).map(|n| if n == 1 { format!("{BIN}/{name}") } else { format!("{BIN}/{name} {n}") }).find(|p| !self.has(p)).unwrap();
            self.was.insert(at.clone(), path.into());
            self.done(FileDo::Move, path, &at);
            self.went = at;
            return Ok(false);
        }
        if what == FileDo::PutBack {
            let Some(mut to) = self.was.remove(path) else { return Err("where it was is not known".into()) };
            if self.has(&to) { to.push_str(" 2"); }
            self.done(FileDo::Move, path, &to);
            self.went = to;
            return Ok(false);
        }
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
    fn keep(&mut self, k: &str, v: &str) -> Result<(), String> { self.kept.push((k.into(), v.into())); Ok(()) }
    fn config(&mut self) -> Vec<(String, String)> { vec![("now".into(), "1798564800".into()), ("timezone".into(), "Europe/Berlin".into())] }
    fn file_stop(&mut self) { self.stopped = true; }
    fn file_went(&self) -> String { self.went.clone() }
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
    fn key(&mut self, k: Key) { self.d.handle(Event::Key(k), &mut self.p); self.show(); }
    /// Draws, and takes what is to be presented: what changes outside of it is noted.
    fn show(&mut self) { self.d.render(); self.d.take_damage(); }
    fn typed(&mut self, t: &str) { for c in t.chars() { self.key(Key::Char(c)); } }
    fn tick(&mut self) { self.now += 400; self.d.tick(self.now, &mut self.p); }
    fn choose(&mut self, name: &str) { let i = self.d.files.items.iter().position(|i| i.name == name); self.d.files.choose(i); assert!(self.d.files.sel.is_some(), "{name}"); }
    fn chosen(&self) -> &str { self.d.files.sel.map_or("", |i| self.d.files.items[i].name.as_str()) }
    fn at(&mut self, x: f32, y: f32) { self.d.handle(Event::Pointer { x: x as i32, y: y as i32 }, &mut self.p); }
    fn button(&mut self, down: bool) { self.d.handle(Event::Button(down), &mut self.p); }
    fn click(&mut self, x: f32, y: f32) { self.at(x, y); self.button(true); self.button(false); }
    fn window(&self) -> aurora_gfx::desktop::Rect { self.d.wins.iter().find(|w| w.app == App::Files).unwrap().r }
    /// Where an item is on the screen.
    fn spot(&self, name: &str) -> (f32, f32) {
        let (r, f) = (self.window(), &self.d.files);
        let g = apps::files_layout(f, r.w, r.h, f.scroll);
        let s = g.slots.iter().find(|s| f.items[s.item].name == name).unwrap();
        (r.x + s.x + s.w * 0.5, r.y + s.y + s.h * 0.5)
    }
    fn names(&self) -> Vec<&str> { self.d.files.chosen().into_iter().map(|i| self.d.files.items[i].name.as_str()).collect() }
    /// A click with keys held.
    fn click_with(&mut self, name: &str, ctrl: bool, shift: bool) {
        let (x, y) = self.spot(name);
        self.at(x, y);
        self.d.handle(Event::With { ctrl, shift }, &mut self.p);
        self.button(true);
        self.button(false);
        self.d.render();
    }
    fn toast(&self) -> String { self.d.toast.as_ref().map(|t| format!("{}: {}", t.title, t.body)).unwrap_or_default() }
}

/// A box drawn with the pointer chooses what it touches; with Ctrl held, what was chosen before stays. Beyond what shows
/// the folder scrolls on by itself.
#[test]
fn choosing_with_a_box() {
    let mut t = T::new();
    for i in 0..30 { t.p.all.insert(format!("/home/alice/note {i:02}.txt"), false); }
    t.d.navigate("/home/alice", &mut t.p);
    t.d.set_verify(true);
    t.show();
    let folders: Vec<String> = t.d.files.items.iter().filter(|i| i.folder).map(|i| i.name.clone()).collect();
    let r = t.window();
    let spot = |t: &T, name: &str| t.spot(name);
    // From the edge beside the items, over a part of the first folder.
    let (x, y) = spot(&t, &folders[0]);
    let edge = r.x + aurora_gfx::theme::RAIL_W + 6.0;
    let press = |t: &mut T, x: f32, y: f32, ctrl: bool| { t.at(x, y); t.d.handle(Event::With { ctrl, shift: false }, &mut t.p); t.button(true); t.show(); };
    let to = |t: &mut T, x: f32, y: f32| { t.at(x, y); t.show(); };
    press(&mut t, edge, y, false);
    to(&mut t, edge + 2.0, y);
    assert!(t.names().is_empty() && !t.d.files.band.as_ref().unwrap().moved, "a slip is no box");
    to(&mut t, x, y + 10.0);
    assert_eq!(t.names(), [folders[0].as_str()]);
    t.button(false);
    assert!(t.d.files.band.is_none() && t.names() == [folders[0].as_str()]);
    t.show();
    // Down to the pointer below the window: it scrolls on until the end, and all files are chosen.
    let (_, first) = spot(&t, "note 00.txt");
    press(&mut t, edge, first, false);
    to(&mut t, x, r.y + r.h + 60.0);
    let shown = t.names().len();
    assert!(shown > 2 && shown < 30, "{shown}");
    assert!(t.d.next_wake() <= t.now + 60, "it goes on by itself");
    let mut steps = 0;
    while t.d.next_wake() <= t.now + 60 && steps < 200 { t.now += 50; t.d.tick(t.now, &mut t.p); t.show(); steps += 1; }
    assert!(steps > 5 && steps < 200, "{steps}");
    assert!(t.names().len() == 30 && t.names().iter().all(|n| n.starts_with("note ")), "{:?}", t.names());
    assert_eq!(t.chosen(), "note 29.txt", "the keyboard goes on from the last");
    // Back up it lets go of what the box no longer touches.
    to(&mut t, x, r.y + 200.0);
    assert!(t.names().len() < 30);
    t.button(false);
    t.show();
    // With Ctrl the ones before stay, and without a box too.
    t.key(Key::Home);
    let (_, y) = spot(&t, "note 00.txt");
    press(&mut t, edge, y, true);
    to(&mut t, edge + 40.0, y + 4.0);
    assert_eq!(t.names(), [folders[0].as_str(), "note 00.txt"]);
    t.button(false);
    press(&mut t, edge, y, true);
    t.button(false);
    assert_eq!(t.names().len(), 2);
    t.click(edge, y);
    assert!(t.names().is_empty());
    let bad: Vec<&String> = t.d.trace.iter().filter(|t| t.contains("changed outside") || t.contains("differ")).collect();
    assert!(bad.is_empty(), "{bad:?}");
}

/// Undo takes back what Files did, the last first, and Redo does it again; something new ends the redoing. What was
/// copied or made goes into the trash can, and nothing is ever written over.
#[test]
fn what_was_done_is_taken_back() {
    let mut t = T::new();
    let start = t.p.all.clone();
    let same = |t: &T| t.p.all.iter().filter(|(p, _)| !p.starts_with("/home/alice/Library")).collect::<Vec<_>>() == start.iter().collect::<Vec<_>>();
    let undo = |t: &mut T| { t.key(Key::Ctrl('z')); for _ in 0..8 { t.tick(); } };
    let redo = |t: &mut T| { t.key(Key::Ctrl('y')); for _ in 0..8 { t.tick(); } };
    undo(&mut t);
    redo(&mut t);
    assert!(same(&t) && !t.d.trace.iter().any(|l| l.contains("undo") || l.contains("redo")), "nothing to take back yet");
    // Another name, and a new folder.
    t.choose("letter.txt");
    t.key(Key::Rename);
    t.typed("post");
    t.key(Key::Enter);
    t.key(Key::Ctrl('n'));
    t.typed("New");
    t.key(Key::Enter);
    assert!(t.p.has("/home/alice/post.txt") && t.p.has("/home/alice/New"));
    undo(&mut t);
    assert!(!t.p.has("/home/alice/New") && t.p.has(&format!("{BIN}/New")), "a new folder may have something in it by now");
    undo(&mut t);
    assert!(same(&t) && t.chosen() == "letter.txt", "{:?}", t.p.all);
    redo(&mut t);
    redo(&mut t);
    assert!(t.p.has("/home/alice/post.txt") && t.p.has("/home/alice/New") && !t.p.has(&format!("{BIN}/New")));
    undo(&mut t);
    undo(&mut t);
    assert!(same(&t));
    // Several moved at once, one of them slowly, and copies; with the folder they went to open.
    t.choose("letter.txt");
    t.key(Key::Ctrl('a'));
    t.d.files.toggle(t.d.files.items.iter().position(|i| i.name == "Documents").unwrap());
    t.key(Key::Ctrl('x'));
    t.d.navigate("/home/alice/Documents", &mut t.p);
    t.key(Key::Ctrl('v'));
    for _ in 0..8 { t.tick(); }
    assert!(["letter.txt", "big.bin", "Trip/in"].iter().all(|n| t.p.has(&format!("/home/alice/Documents/{n}")) && !t.p.has(&format!("/home/alice/{n}"))), "{:?}", t.p.all);
    undo(&mut t);
    assert!(same(&t) && t.d.files.items.is_empty());
    redo(&mut t);
    assert!(t.p.has("/home/alice/Documents/big.bin"));
    undo(&mut t);
    // Deleted things come back; one of that name made since stays, and is not deleted by doing it again.
    t.d.navigate("/home/alice", &mut t.p);
    t.choose("letter.txt");
    t.key(Key::Delete);
    t.p.all.insert("/home/alice/letter.txt".into(), false);
    undo(&mut t);
    assert!(t.p.has("/home/alice/letter.txt 2"));
    redo(&mut t);
    assert!(t.p.has("/home/alice/letter.txt") && !t.p.has("/home/alice/letter.txt 2") && t.p.has(&format!("{BIN}/letter.txt 2")));
    // Something new: what was taken back before is not done again.
    undo(&mut t);
    t.choose("letter.txt 2");
    t.key(Key::Ctrl('c'));
    t.key(Key::Ctrl('v'));
    t.key(Key::FocusMenus);
    t.key(Key::Right);
    let can = |t: &T, n: &str| t.d.menu.as_ref().unwrap().items.iter().find(|i| i.name == n).unwrap().on;
    assert!(can(&t, "Undo") && !can(&t, "Redo"));
    t.key(Key::Enter);
    assert!(t.d.trace.iter().any(|l| l == "menu: chose Undo") && !t.p.has("/home/alice/letter copy.txt 2"), "{:?}", t.p.all);
    // On a stick a copy is deleted for good, so that is asked first.
    t.choose("Trip");
    t.key(Key::Ctrl('c'));
    t.d.navigate("/media/stick", &mut t.p);
    t.key(Key::Ctrl('v'));
    assert!(t.p.has("/media/stick/Trip"));
    t.key(Key::Ctrl('z'));
    assert_eq!(t.d.asking.as_ref().map(|s| s.question()), Some("Delete “Trip” and everything in it?".into()));
    t.key(Key::Escape);
    assert!(t.p.has("/media/stick/Trip"));
    // It says so where the person cannot see it. And nobody else takes back what one has done.
    t.d.navigate("/home/alice", &mut t.p);
    t.choose("letter.txt");
    t.key(Key::Delete);
    t.d.navigate("/home/alice/Documents", &mut t.p);
    undo(&mut t);
    assert_eq!(t.toast(), "Put back: letter.txt");
    t.key(Key::Ctrl('n'));
    t.key(Key::Enter);
    assert!(can_undo(&mut t));
    t.p.user = "bob";
    t.d.shell_effects(vec![aurora_gfx::provider::Effect::UserChanged], &mut t.p);
    assert!(!can_undo(&mut t));
}
fn can_undo(t: &mut T) -> bool {
    t.d.ensure_open(App::Files, &mut t.p);
    t.key(Key::FocusMenus);
    t.key(Key::Right);
    let on = t.d.menu.as_ref().unwrap().items.iter().find(|i| i.name == "Undo").unwrap().on;
    t.key(Key::Escape);
    on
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
fn nothing_is_deleted_for_good_without_asking() {
    let mut t = T::new();
    t.key(Key::Erase);
    assert!(t.d.asking.is_none(), "nothing is chosen");
    t.choose("Trip");
    t.key(Key::Erase);
    assert!(t.d.a11y_tree().children.last().unwrap().name.contains("“Trip” and everything in it? This can’t be undone."));
    // One key more does nothing yet.
    t.key(Key::Enter);
    assert!(t.d.asking.is_none() && t.p.has("/home/alice/Trip"));
    t.key(Key::Erase);
    t.key(Key::Tab);
    assert_eq!(t.d.asking.as_ref().unwrap().at, Stop::Go);
    t.key(Key::Enter);
    assert!(!t.p.has("/home/alice/Trip") && !t.p.has("/home/alice/Trip/a.txt") && t.d.files.sel.is_none() && t.d.files.items.iter().all(|i| i.name != "Trip"));
    // By pointer.
    t.choose("letter.txt");
    t.key(Key::Erase);
    let (_, go) = filesheet::buttons(1280.0, 800.0);
    t.click(go.x + 20.0, go.y + 10.0);
    assert!(!t.p.has("/home/alice/letter.txt"));
}

#[test]
fn deleted_things_wait_in_the_trash() {
    let mut t = T::new();
    let trash = |t: &mut T| t.d.navigate(BIN, &mut t.p);
    // There is no such folder yet: it is empty, and nothing is wrong.
    trash(&mut t);
    assert!(t.d.files.error.is_none() && t.d.files.items.is_empty());
    let count = |t: &T| { let r = t.window(); t.d.files.rail_counts[apps::rail_rows(&t.d.files.devices, r.h).iter().position(|r| r.name == "Trash").unwrap()] };
    assert_eq!(count(&t), Some(0));
    t.d.navigate("/home/alice", &mut t.p);
    t.choose("Trip");
    t.key(Key::Delete);
    assert!(t.d.asking.is_none() && !t.p.has("/home/alice/Trip") && t.p.has(&format!("{BIN}/Trip/a.txt")) && count(&t) == Some(1));
    // Dropped on it is the same.
    let (r, letter) = (t.window(), t.spot("letter.txt"));
    let row = apps::rail_rows(&t.d.files.devices, r.h).into_iter().find(|r| r.name == "Trash").unwrap().rect();
    t.at(letter.0, letter.1);
    t.button(true);
    t.at(r.x + row.x + 20.0, r.y + row.y + 5.0);
    t.button(false);
    assert!(t.p.has(&format!("{BIN}/letter.txt")) && !t.p.has("/home/alice/letter.txt"));
    // From there back; or, after the question, for good.
    trash(&mut t);
    assert_eq!(apps::crumbs(BIN, "/home/alice", &t.d.files.devices), [("Trash".to_string(), BIN.to_string())]);
    t.key(Key::Ctrl('n'));
    assert!(t.d.asking.is_none(), "no new folders in there");
    t.choose("Trip");
    t.key(Key::FocusMenus);
    let items: Vec<&str> = t.d.menu.as_ref().unwrap().items.iter().map(|i| i.name).collect();
    assert_eq!(items, ["New Text Document", "New Folder\u{2026}", "Open", "Quick Look", "Edit in Text Editor", "Rename\u{2026}", "Print\u{2026}", "Put Back", "Delete\u{2026}", "Empty Trash\u{2026}"]);
    t.key(Key::Char('p'));
    if t.d.menu.is_some() { t.key(Key::Char('p')); }
    if t.d.menu.is_some() { t.key(Key::Enter); }
    assert!(t.p.has("/home/alice/Trip/a.txt") && !t.p.has(&format!("{BIN}/Trip")), "{:?}", t.d.trace);
    t.choose("letter.txt");
    t.key(Key::Delete);
    assert!(t.d.asking.as_ref().unwrap().question().contains("letter.txt"));
    t.key(Key::Escape);
    t.d.navigate("/home/alice", &mut t.p);
    t.choose("big.bin");
    t.key(Key::Delete);
    trash(&mut t);
    t.key(Key::FocusMenus);
    t.key(Key::Up);
    t.key(Key::Enter);
    assert_eq!(t.d.asking.as_ref().unwrap().question(), "Delete everything in the Trash?");
    t.key(Key::Tab);
    t.key(Key::Enter);
    // (The big one takes a while, the other waits for it.)
    assert!(t.d.files.work.as_ref().is_some_and(|k| k.text == "Deleting big.bin (1/2)"));
    for _ in 0..4 { t.tick(); }
    assert!(t.d.files.work.is_none() && t.d.files.items.is_empty() && t.p.has(BIN));
    // What the can does not take, and what another disk has, is asked about.
    t.p.all.insert("/home/alice/system.txt".into(), false);
    t.d.navigate("/home/alice", &mut t.p);
    t.choose("system.txt");
    t.key(Key::Delete);
    assert_eq!(t.d.asking.as_ref().map(|s| (s.msg.as_str(), s.old.as_str())), Some(("access denied", "system.txt")));
    t.key(Key::Escape);
    t.p.all.insert("/media/stick/old.txt".into(), false);
    t.d.navigate("/media/stick", &mut t.p);
    t.choose("old.txt");
    t.key(Key::Delete);
    assert!(t.d.asking.is_some() && t.p.has("/media/stick/old.txt"));
}

#[test]
fn several_at_once() {
    let mut t = T::new();
    // By the keyboard: from the first on, as they stand in the window (folders, then files).
    t.key(Key::Home);
    t.key(Key::Right.with_shift(true));
    assert_eq!(t.names(), ["Documents", "Trip"]);
    t.key(Key::Down.with_shift(true));
    assert_eq!(t.names(), ["Documents", "Trip", "big.bin"]);
    t.key(Key::Up.with_shift(true));
    assert_eq!(t.names().len(), 1 + (t.chosen() == "Trip") as usize);
    let tree = t.d.a11y_tree();
    assert_eq!(tree.count_focused(), 1);
    t.key(Key::Ctrl('a'));
    assert_eq!(t.names().len(), 4);
    assert!(t.d.a11y_tree().messages().iter().any(|n| n.name == "4 of 4 items chosen"));
    t.key(Key::Rename);
    // One name for all of them there is not, and nothing to print.
    assert!(t.d.asking.is_none() && t.d.files.printable().is_none());
    // By the pointer: with Ctrl one more or less, with Shift all up to there; without, that one alone.
    t.click_with("Trip", false, false);
    assert_eq!(t.names(), ["Trip"]);
    t.click_with("letter.txt", true, false);
    t.click_with("Documents", true, false);
    t.click_with("Trip", true, false);
    assert_eq!(t.names(), ["Documents", "letter.txt"]);
    t.click_with("letter.txt", false, false);
    t.click_with("Documents", false, true);
    assert_eq!(t.names().len(), 4);
    // A click on one of several chooses it alone, and does not open it; the next click does.
    t.click_with("letter.txt", false, false);
    assert_eq!((t.names(), t.d.wins.iter().any(|w| w.app == App::Notes)), (vec!["letter.txt"], false));
    t.click_with("letter.txt", false, false);
    assert!(t.d.wins.iter().any(|w| w.app == App::Notes));
    t.d.close(App::Notes);
    // Copied beside themselves, each gets a name of its own, and the copies are chosen.
    t.p.all.insert("/home/alice/letter copy.txt".into(), false);
    t.d.navigate("/home/alice", &mut t.p);
    t.choose("letter.txt");
    t.click_with("letter copy.txt", true, false);
    t.key(Key::Ctrl('c'));
    t.key(Key::Ctrl('v'));
    assert_eq!(t.names(), ["letter copy 2.txt", "letter copy 3.txt"]);
    // Moved by dragging one of them; what is taken there is said, and the others go.
    t.p.all.insert("/home/alice/Documents/letter copy 2.txt".into(), false);
    let (from, to) = (t.spot("letter copy 3.txt"), t.spot("Documents"));
    t.at(from.0, from.1);
    t.button(true);
    t.at(to.0, to.1);
    t.button(false);
    assert!(t.p.has("/home/alice/Documents/letter copy 3.txt") && t.p.has("/home/alice/letter copy 2.txt") && !t.p.has("/home/alice/letter copy 3.txt"));
    assert_eq!(t.toast(), "Not moved: letter copy 2.txt: there is something with that name already");
    // Into the trash together, after which nothing is chosen.
    t.key(Key::Ctrl('a'));
    t.click_with("Documents", true, false);
    t.click_with("big.bin", true, false);
    t.key(Key::Delete);
    assert_eq!(t.d.files.items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["Documents", "Library", "big.bin"]);
    assert!(t.names().is_empty());
    // For good: how many.
    t.key(Key::Ctrl('a'));
    t.key(Key::Erase);
    assert_eq!(t.d.asking.as_ref().unwrap().question(), "Delete 3 items and everything in them?");
}

#[test]
fn many_go_on_behind_the_lock_and_can_be_stopped() {
    let mut t = T::new();
    for i in 0..40 { t.p.all.insert(format!("/home/alice/Documents/f{i:02}.txt"), false); }
    for i in 0..3 { t.p.all.insert(format!("/home/alice/Documents/big{i}.bin"), false); }
    t.d.navigate("/home/alice/Documents", &mut t.p);
    t.key(Key::Ctrl('a'));
    t.key(Key::Ctrl('c'));
    t.d.navigate("/media/stick", &mut t.p);
    t.key(Key::Ctrl('v'));
    // The three that take long come first; the desktop has a picture between them and the many short ones.
    let there = |t: &T| t.p.all.keys().filter(|p| p.starts_with("/media/stick/")).count();
    assert_eq!(there(&t), 0);
    t.d.lock("test", &mut t.p);
    for _ in 0..13 { t.tick(); }
    assert!(there(&t) > 3 && there(&t) < 43 && t.d.files.work.is_some() && t.d.next_wake() <= t.now, "{}", there(&t));
    for _ in 0..3 { t.tick(); }
    assert_eq!((there(&t), t.d.files.work.is_none()), (43, true));
    // What was done is not on the sign-in screen.
    assert!(t.d.toast.is_none() && t.d.trace.iter().any(|l| l == "toast: kept quiet (screen locked): Copied"));
    t.d.locked = None;
    // Stopped: those that are done stay, the rest is not begun.
    t.d.navigate("/home/alice/Documents", &mut t.p);
    t.key(Key::Ctrl('a'));
    t.key(Key::Ctrl('c'));
    t.d.navigate("/home/alice/Trip/in", &mut t.p);
    t.key(Key::Ctrl('v'));
    for _ in 0..4 { t.tick(); }
    let (r, s) = (t.window(), apps::files_stop(t.window().w, t.window().h));
    t.click(r.x + s.x + 10.0, r.y + s.y + 10.0);
    t.tick();
    assert!(t.d.files.work.is_none() && t.p.has("/home/alice/Trip/in/big0.bin") && !t.p.has("/home/alice/Trip/in/f00.txt"));
    // Somebody else who signs in has none of it done in their name.
    t.p.fails = "";
    t.d.navigate("/home/alice/Trip", &mut t.p);
    t.d.navigate("/home/alice/Documents", &mut t.p);
    t.key(Key::Ctrl('a'));
    t.key(Key::Ctrl('c'));
    t.d.navigate("/home/alice/Trip", &mut t.p);
    t.key(Key::Ctrl('v'));
    let n = t.p.all.len();
    t.p.user = "bob";
    for _ in 0..9 { t.tick(); }
    assert_eq!(t.p.all.len(), n);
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
    assert_eq!(t.d.files.cut, ["/home/alice/letter.txt"]);
    t.d.navigate("/home/alice/Documents", &mut t.p);
    t.key(Key::Ctrl('v'));
    assert!(t.p.has("/home/alice/Documents/letter.txt") && !t.p.has("/home/alice/letter.txt") && t.d.files.cut.is_empty() && t.chosen() == "letter.txt");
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
    t.d.files.choose(None);
    drag(&mut t, trip, (trip.0 + 20.0, trip.1));
    t.d.files.choose(None);
    let out = (r.x + r.w - 30.0, r.y + r.h + 60.0);
    drag(&mut t, big, out);
    assert_eq!(t.p.all.len(), n);
    // What has the name already is not overwritten.
    t.p.all.insert("/home/alice/Documents/big.bin".into(), false);
    t.d.files.choose(None);
    let docs = t.spot("Documents");
    drag(&mut t, big, docs);
    assert_eq!(t.toast(), "Not moved: there is something with that name already");
}

/// What others do in the folder shows, with the same things chosen and at the same place; it is read again once for many
/// changes, and not while nobody sees it or something is held.
#[test]
fn what_others_change_shows() {
    let mut t = T::new();
    t.d.set_verify(true);
    for i in 0..30 { t.p.all.insert(format!("/home/alice/note {i:02}.txt"), false); }
    t.d.navigate("/home/alice", &mut t.p);
    t.tick();
    t.show();
    assert!(t.p.told_of[0] == "/home/alice" && t.p.told_of.iter().any(|p| p == BIN) && t.p.told_of.iter().any(|p| p == "/media/stick"), "{:?}", t.p.told_of);
    t.choose("note 05.txt");
    let at = |t: &T, n: &str| t.d.files.items.iter().position(|i| i.name == n).unwrap();
    t.d.files.more = vec![at(&t, "note 07.txt"), at(&t, "note 09.txt")];
    t.d.files.scroll = 100.0;
    t.show();
    // Three files at once: the desktop is told once, and asks to be woken once.
    let reads = t.p.reads;
    for n in ["a new one.txt", "note 00a.txt", "Zoo.txt"] { t.p.all.insert(format!("/home/alice/{n}"), false); }
    t.p.all.remove("/home/alice/note 07.txt");
    for _ in 0..3 { t.d.files_changed(); }
    assert!(t.d.next_wake() <= t.now + 1000 && !t.d.files.items.iter().any(|i| i.name == "Zoo.txt"));
    for _ in 0..5 { t.tick(); t.show(); }
    assert_eq!(t.p.reads, reads + 1);
    assert!(t.d.files.items.iter().any(|i| i.name == "Zoo.txt"));
    assert_eq!(t.names(), ["note 05.txt", "note 09.txt"], "chosen by name, not by place");
    assert_eq!(t.d.files.scroll, 100.0);
    assert_eq!(t.d.files.stale, None);
    // Told of something that does not show: nothing is drawn.
    t.d.files_changed();
    t.now += 2000;
    assert!(t.d.tick(t.now, &mut t.p) == aurora_gfx::Redraw::None);
    // Not while a button is held (what is under it stays there), nor minimised, nor behind the sign-in screen.
    let (x, y) = t.spot("note 09.txt");
    t.at(x, y);
    t.button(true);
    t.p.all.insert("/home/alice/late.txt".into(), false);
    t.d.files_changed();
    for _ in 0..5 { t.tick(); }
    assert!(!t.d.files.items.iter().any(|i| i.name == "late.txt"));
    t.button(false);
    assert!(t.d.next_wake() <= t.now);
    t.tick();
    assert!(t.d.files.items.iter().any(|i| i.name == "late.txt"));
    let i = t.d.wins.iter().position(|w| w.app == App::Files).unwrap();
    t.d.wins[i].min = true;
    let reads = t.p.reads;
    t.p.all.remove("/home/alice/late.txt");
    t.d.files_changed();
    for _ in 0..5 { t.tick(); }
    assert_eq!(t.p.reads, reads);
    t.d.ensure_open(App::Files, &mut t.p);
    assert!(t.p.reads == reads + 1 && !t.d.files.items.iter().any(|i| i.name == "late.txt"));
    t.show();
}

/// The folder that shows goes, or its disk: the next one up that is there shows. A disk that comes shows beside it.
#[test]
fn a_folder_or_a_disk_goes_and_comes() {
    let mut t = T::new();
    t.d.navigate("/home/alice/Trip/in", &mut t.p);
    t.p.done(FileDo::Remove, "/home/alice/Trip", "");
    t.d.files_changed();
    t.now += 2000;
    t.tick();
    assert!(t.d.files.path == "/home/alice" && t.d.files.error.is_none());
    t.d.navigate("/media/stick", &mut t.p);
    assert_eq!(t.d.files.devices.len(), 2);
    t.p.all.remove("/media/stick");
    t.d.files_changed();
    t.now += 2000;
    t.tick();
    assert_eq!((t.d.files.path.as_str(), t.d.files.devices.len()), ("/media", 1));
    t.d.navigate("/home/alice", &mut t.p);
    t.p.all.insert("/media/stick".into(), true);
    t.d.files_changed();
    t.now += 2000;
    t.tick();
    assert_eq!((t.d.files.path.as_str(), t.d.files.devices.len()), ("/home/alice", 2));
    // The trash can is made when the first thing goes there: without it, it shows as empty and stays.
    t.d.navigate(BIN, &mut t.p);
    t.d.files_changed();
    t.now += 2000;
    t.tick();
    assert!(t.d.files.path == BIN && t.d.files.error.is_none());
}

/// The folders for a person's own things are never a mistake: one that is missing counts nothing, and is made when somebody goes there or
/// lets something go on it. Other folders are not made, nor these on a disk that has no home.
#[test]
fn own_places_are_there_when_they_are_needed() {
    let mut t = T::new();
    for f in ["Documents", "Downloads", "Pictures", "Projects"] { t.p.all.retain(|p, _| !p.starts_with(&format!("/home/alice/{f}"))); }
    t.p.all.insert("/home/alice/sun.png".into(), false);
    t.d.navigate("/home/alice", &mut t.p);
    let rows = apps::rail_rows(&t.d.files.devices, t.window().h);
    let count = |t: &T, name: &str| t.d.files.rail_counts[rows.iter().position(|r| r.name == name).unwrap()];
    for f in ["Documents", "Downloads", "Pictures", "Projects", "Trash"] { assert_eq!(count(&t, f), Some(0), "{f}"); }
    assert_eq!(count(&t, "Team"), None);
    t.d.navigate("/home/alice/Pictures", &mut t.p);
    assert!(t.d.files.error.is_none() && t.d.files.items.is_empty() && t.p.has("/home/alice/Pictures") && !t.p.has("/home/alice/Documents"));
    t.d.navigate("/home/alice/Letters", &mut t.p);
    assert!(t.d.files.error.is_some() && !t.p.has("/home/alice/Letters"));
    // One is deleted while it shows: it stays away until somebody goes there again.
    t.d.navigate("/home/alice", &mut t.p);
    t.choose("sun.png");
    let (w, from) = (t.window(), t.d.files.sel.unwrap());
    let g = apps::files_layout(&t.d.files, w.w, w.h, 0.0);
    let s = g.slots.iter().find(|s| s.item == from).unwrap();
    let to = rows.iter().find(|r| r.name == "Projects").unwrap().rect();
    let (a, b) = ((w.x + s.x + 20.0, w.y + s.y + s.h * 0.5), (w.x + to.x + 40.0, w.y + to.y + to.h * 0.5));
    t.at(a.0, a.1);
    t.button(true);
    for k in 1..=8 { let k = k as f32 / 8.0; t.at(a.0 + (b.0 - a.0) * k, a.1 + (b.1 - a.1) * k); }
    t.button(false);
    assert!(t.p.has("/home/alice/Projects/sun.png") && !t.p.has("/home/alice/sun.png"), "{:?}", t.p.all);
    t.p.all.clear();
    t.d.navigate("/home/alice/Documents", &mut t.p);
    assert!(t.d.files.error.is_some() && t.p.all.is_empty());
}

/// The places come nearer to each other before a disk has no room.
#[test]
fn places_make_room_for_disks() {
    let disks = |n: usize| (0..n).map(|i| Vol { name: format!("Disk {i}"), path: format!("/media/{i}"), fs: "FAT32".into(), read_only: false, shared: false }).collect::<Vec<_>>();
    let places: usize = apps::RAIL_ITEMS.iter().map(|(_, r)| r.len()).sum();
    for (n, h, shown) in [(0, 486.0, 0), (2, 486.0, 2), (3, 486.0, 3), (4, 486.0, 3), (9, 700.0, 9)] {
        let all = apps::rail_rows(&disks(n), h);
        assert_eq!(all.len(), places + shown, "{n} at {h}");
        assert!(all.windows(2).all(|r| r[0].y + r[0].h <= r[1].y + 0.01) && all.iter().all(|r| r.h >= 23.9 && r.y + r.h <= h), "{n} at {h}");
        if n < 3 { assert_eq!(all[1].h, 28.0); }
    }
}

/// Every place of the sidebar has a sign of its own, at each size it is shown in, and an empty folder shows the one it has.
#[test]
fn places_have_signs_of_their_own() {
    use aurora_gfx::canvas::Canvas;
    let all: Vec<_> = apps::RAIL_ITEMS.iter().flat_map(|(_, rows)| rows.iter().map(|r| r.2)).chain([apps::PlaceIcon::Folder, apps::PlaceIcon::Disk, apps::PlaceIcon::Removable]).collect();
    assert_eq!(all.len(), 12);
    for (side, s) in [(24usize, 15.0f32), (48, 30.0), (64, 40.0)] {
        let drawn: Vec<Vec<u32>> = all.iter().map(|&k| {
            let mut cv = Canvas::new(side, side, 0xFFFFFF);
            apps::place_icon(&mut cv, k, side as f32 * 0.5, side as f32 * 0.5, s, 0x223044);
            // Within its room, and about as heavy as the others.
            let ink = cv.px.iter().filter(|&&c| c != 0xFFFFFF).count() as f32 / (s * s);
            assert!((0.25..1.0).contains(&ink), "{k:?} at {side}: {ink}");
            for i in 0..side { for p in [i, side * (side - 1) + i, side * i, side * i + side - 1] { assert_eq!(cv.px[p], 0xFFFFFF, "{k:?} at {side}"); } }
            cv.px
        }).collect();
        for i in 0..drawn.len() { for j in 0..i {
            let other = drawn[i].iter().zip(&drawn[j]).filter(|(a, b)| a != b).count() as f32 / (s * s);
            assert!(other > 0.15, "{:?} and {:?} at {side}: {other}", all[i], all[j]);
        } }
    }
}

/// Folders are cards or in a list with the files, and it is sorted by what a person presses: a heading, a button, the menu or
/// with the keyboard. It is kept for them, what is chosen stays chosen, and every change shows.
#[test]
fn sorted_and_shown_as_a_person_wants() {
    use aurora_gfx::filelist::{self, By, View};
    let mut t = T::new();
    for (n, size, changed) in [("file10.txt", 5, 1_798_560_000), ("File2.txt", 900, 1_798_000_000), ("budget.csv", 70_000, 1_600_000_000)] {
        t.p.all.insert(format!("/home/alice/{n}"), false);
        t.p.facts.insert(format!("/home/alice/{n}"), (size, changed));
    }
    t.d.navigate("/home/alice", &mut t.p);
    t.d.set_verify(true);
    t.show();
    let order = |t: &T| t.d.files.items.iter().map(|i| i.name.clone()).collect::<Vec<_>>().join(" ");
    assert_eq!(order(&t), "Documents Trip big.bin budget.csv File2.txt file10.txt letter.txt");
    assert_eq!([1, 3, 4, 5].map(|i| t.d.files.when(t.d.files.items[i].changed)), ["\u{2013}", "13/09/2020", "23 Dec", "17:00"]);
    // What has a name is pressed in its middle.
    fn node(t: &T, name: &str) -> aurora_gfx::a11y::Node {
        fn find(n: &aurora_gfx::a11y::Node, name: &str) -> Option<aurora_gfx::a11y::Node> { if n.name == name { Some(n.clone()) } else { n.children.iter().find_map(|c| find(c, name)) } }
        find(&t.d.a11y_tree(), name).unwrap_or_else(|| panic!("no {name}: {:#?}", t.d.a11y_tree().lines()))
    }
    let press = |t: &mut T, name: &str| { let b = node(t, name).bounds; t.click(b.x + b.w * 0.5, b.y + b.h * 0.5); t.show(); t.tick(); };
    // (With the reader on, everything a person can press has its name and place.)
    t.d.access_command("reader", "on");
    t.choose("letter.txt");
    t.tick();
    press(&mut t, "Sort by Size");
    assert_eq!(order(&t), "Trip Documents budget.csv File2.txt big.bin letter.txt file10.txt");
    assert_eq!((t.chosen(), node(&t, "Sort by Size").value.as_str(), node(&t, "Sort by Name").value.as_str()), ("letter.txt", "descending", ""));
    press(&mut t, "Sort by Size");
    assert_eq!(order(&t), "Documents Trip file10.txt big.bin letter.txt File2.txt budget.csv");
    press(&mut t, "Everything as a List");
    assert!(t.d.files.view.how == filelist::How::List && t.chosen() == "letter.txt");
    press(&mut t, "Sort by Date Changed");
    assert_eq!(order(&t), "Documents Trip file10.txt File2.txt budget.csv big.bin letter.txt");
    assert_eq!(t.p.kept.iter().map(|k| format!("{} {}", k.0, k.1)).collect::<Vec<_>>(), ["files size down", "files size", "files size rows", "files changed down rows"]);
    // The menu says how it is, and does the same.
    let ticked = |t: &T| t.d.menu.as_ref().unwrap().items.iter().filter(|i| i.tick).map(|i| i.name).collect::<Vec<_>>();
    press(&mut t, "View");
    assert_eq!(ticked(&t)[..2], ["Everything as a List", "Sort by Date Changed"]);
    press(&mut t, "The Other Way Round");
    assert_eq!(order(&t), "Documents Trip big.bin letter.txt budget.csv File2.txt file10.txt");
    // The one it is sorted by already changes nothing.
    press(&mut t, "View");
    press(&mut t, "Sort by Date Changed");
    assert_eq!((t.d.files.view.text().as_str(), t.p.kept.len()), ("changed rows", 5));
    press(&mut t, "View");
    press(&mut t, "Everything as Cards");
    assert_eq!((t.d.files.view.text().as_str(), order(&t).as_str(), t.chosen()), ("changed cards", "Documents Trip big.bin letter.txt budget.csv File2.txt file10.txt", "letter.txt"));
    press(&mut t, "View");
    assert_eq!(ticked(&t)[..2], ["Everything as Cards", "Sort by Date Changed"]);
    press(&mut t, "Everything as a List");
    // From the list the keyboard goes back to the headings, along them, and presses one.
    t.key(Key::BackTab);
    for k in [Key::Right, Key::Enter] { t.key(k); }
    assert_eq!(t.d.files.view, View { by: By::Kind, down: false, how: filelist::How::List }, "{:?}", t.d.trace);
    assert_eq!(order(&t), "Documents Trip big.bin budget.csv File2.txt file10.txt letter.txt");
    // In a list the headings stay where they are when it scrolls, and one can be pressed there.
    for i in 0..40 { t.p.all.insert(format!("/home/alice/more {i}.txt"), false); }
    t.d.navigate("/home/alice", &mut t.p);
    for k in [Key::Tab, Key::End] { t.key(k); }
    t.tick();
    assert!(t.d.files.scroll > 500.0);
    let place = node(&t, "Sort by Name").bounds;
    let name = t.chosen().to_string();
    press(&mut t, "Sort by Name");
    assert_eq!((t.chosen(), node(&t, "Sort by Name").bounds), (name.as_str(), place));
    let (_, y) = t.spot(&name);
    let r = t.window();
    assert!(y > r.y + 76.0 && y < r.y + r.h - 34.0, "{y}");
    // More that comes is where it belongs, and what was chosen is.
    t.p.all.insert("/home/alice/more 7b.txt".into(), false);
    t.d.files_changed();
    for _ in 0..5 { t.tick(); }
    let at = |t: &T, n: &str| t.d.files.items.iter().position(|i| i.name == n).unwrap();
    assert_eq!((at(&t, "more 7b.txt"), at(&t, "more 10.txt")), (at(&t, "more 7.txt") + 1, at(&t, "more 9.txt") + 1));
    assert_eq!(t.chosen(), name);
    // The pointer draws its box and opens what it is on in a list, too.
    t.key(Key::Home);
    let (x, y) = t.spot("Trip");
    t.click(x, y);
    t.click(x, y);
    assert_eq!(t.d.files.path, "/home/alice/Trip");
    // For somebody else it is as it was made.
    assert!(filelist::View::default() == View { by: By::Name, down: false, how: filelist::How::Folders });
}

/// The folder that is open is always in the title bar; when there is no room, the first ones on the way give way to it.
#[test]
fn a_long_way_in_the_title_bar() {
    let mut f = common::fonts();
    let path = "/home/alice/Work/A project with a long name/Second quarter/Reports";
    let shown = |f: &mut _, end: f32| apps::trail(f, path, "/home/alice", &[], end);
    let all = shown(&mut f, 2000.0);
    assert_eq!(all.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), ["Home", "Work", "A project with a long name", "Second quarter", "Reports"]);
    let mut had = all.len();
    for end in (330..2000).rev().step_by(3) {
        let v = shown(&mut f, end as f32);
        let last = v.last().unwrap();
        assert!(last.path == path && last.name == "Reports" && last.x.1 <= end as f32 + 0.5, "{end}: {:?}", last.x);
        assert!(v.windows(2).all(|w| w[0].x.1 < w[1].x.0 && w[1].path.starts_with(&w[0].path)));
        // Three dots lead to the folder right before the first that shows.
        if v.len() > 1 && v[0].text == "\u{2026}" { assert!(v[1].path.rsplit_once('/').unwrap().0 == v[0].path && v[0].name != v[0].text); }
        let n = v.iter().filter(|c| c.text != "\u{2026}").count();
        assert!(n <= had);
        had = n;
    }
    assert_eq!(had, 1);
}
