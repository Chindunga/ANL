//! Small pictures in Files, with everything as cards: only what shows is read, one after the other, each once; what cannot be
//! read has its sign; nothing of it is logged by name, and nothing of one person is left for the next.
mod common;
use aurora_gfx::filelist::{How, View};
use aurora_gfx::provider::{Found, Item, Provider, Run};
use aurora_gfx::{App, Desktop, Event, Key, Redraw};

const HOME: &str = "/home/alice";

/// A folder with `n` pictures and a text, and what was asked about them.
struct Disk { n: usize, asked: Vec<(String, u32, u32)>, refuse: Option<String>, newer: u64 }
impl Provider for Disk {
    fn user_name(&self) -> String { "alice".into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { HOME.into() }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, path: &str) -> Result<Vec<Item>, String> {
        let it = |name: String, folder, changed| Item { name, folder, public: false, size: 5000, encrypted: true, system: false, changed };
        if path != HOME { return Ok(vec![it("inside.png".into(), false, 0)]); }
        Ok([it("Album".into(), true, 0), it("a letter.txt".into(), false, 0)].into_iter().chain((0..self.n).map(|i| it(format!("p{i:03}.png"), false, if i == 0 { self.newer } else { 0 }))).collect())
    }
    fn read_text(&mut self, _: &str) -> Result<String, String> { Err("no".into()) }
    fn is_dir(&mut self, p: &str) -> Option<bool> { Some(p.ends_with("Album")) }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, _: &str) -> Run { Run::default() }
    fn preview(&mut self, path: &str, w: u32, h: u32) -> Result<(), String> {
        self.asked.push((path.into(), w, h));
        if self.refuse.as_ref().is_some_and(|r| path.ends_with(r.as_str())) { Err("it is marked secret".into()) } else { Ok(()) }
    }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
}

struct T { d: Desktop, p: Disk, now: u64 }
impl T {
    fn new(n: usize) -> T {
        let mut p = Disk { n, asked: Vec::new(), refuse: None, newer: 0 };
        let mut d = Desktop::new(1280, 800, common::fonts(), &mut p, Vec::new(), "08:30".into());
        d.set_verify(true);
        d.ensure_open(App::Files, &mut p);
        d.navigate(HOME, &mut p);
        let mut t = T { d, p, now: 1000 };
        t.wait(16);
        assert!(t.p.asked.is_empty(), "a list has none");
        t.show(How::Cards);
        t
    }
    fn show(&mut self, how: How) {
        // The same as with its button in the title bar.
        let r = self.d.wins.iter().find(|w| w.app == App::Files).unwrap().r;
        let b = aurora_gfx::filelist::view_buttons(r.w).unwrap()[How::ALL.iter().position(|h| *h == how).unwrap()];
        self.d.handle(Event::Pointer { x: (r.x + b.x + 9.0) as i32, y: (r.y + b.y + 9.0) as i32 }, &mut self.p);
        for down in [true, false] { self.d.handle(Event::Button(down), &mut self.p); }
        assert_eq!(self.d.files.view, View { how, ..View::default() });
        self.wait(16);
    }
    fn wait(&mut self, ms: u64) { self.now += ms; self.d.tick(self.now, &mut self.p); self.d.render(); assert_eq!(self.d.comp.misses, 0, "a frame differs from one drawn anew"); }
    /// The one asked for last comes, in this colour.
    fn comes(&mut self, w: usize, h: usize, c: u32) -> Redraw { let r = self.d.previewed(Ok((&vec![c; w * h], w, h)), &mut self.p); self.wait(16); r }
    fn asked(&mut self) -> Vec<String> { std::mem::take(&mut self.p.asked).into_iter().map(|a| a.0.rsplit('/').next().unwrap().to_string()).collect() }
    fn dots(&self, c: u32) -> usize { self.d.back().px.iter().filter(|p| **p == c).count() }
}

#[test]
fn those_that_show_are_read_one_after_the_other() {
    let mut t = T::new(4);
    assert_eq!(t.p.asked, [(format!("{HOME}/p000.png"), 100, 78)]);
    // Nothing else as long as that takes.
    for _ in 0..5 { t.wait(500); }
    assert_eq!(t.asked().len(), 1);
    assert_eq!(t.comes(100, 75, 0xFF_00_01), Redraw::Full);
    assert_eq!(t.dots(0xFF_00_01), 98 * 73, "all of it but its edge");
    assert_eq!(t.asked(), ["p001.png"]);
    // One that cannot be read, and one that is larger than was said: they have their signs, and the next ones come.
    assert_eq!(t.d.previewed(Err("it is damaged".into()), &mut t.p), Redraw::None);
    assert_eq!(t.asked(), ["p002.png"]);
    t.comes(101, 78, 0x00_FF_01);
    assert_eq!((t.asked(), t.dots(0x00_FF_01)), (vec!["p003.png".to_string()], 0));
    // A small one is as large as it is, without an edge.
    t.comes(16, 16, 0x00_01_FF);
    assert_eq!((t.asked(), t.dots(0x00_01_FF)), (vec![], 256));
    let log = t.d.trace.join("\n");
    assert!(log.contains("files: small pictures: 2 of 4 there") && !log.contains("png") && !log.contains("damaged"), "{log}");
    // They are kept: not read again when the folder is, or after it showed as a list.
    t.show(How::List); t.show(How::Cards); t.d.navigate(HOME, &mut t.p); t.wait(16);
    assert_eq!((t.asked(), t.dots(0xFF_00_01)), (vec![], 98 * 73));
    // One that was changed is another one.
    t.p.newer = 77; t.d.navigate(HOME, &mut t.p); t.wait(16);
    assert_eq!((t.asked(), t.dots(0xFF_00_01)), (vec!["p000.png".to_string()], 0));
}

#[test]
fn what_does_not_show_is_not_read() {
    let mut t = T::new(300);
    let mut first = Vec::new();
    while let Some(n) = t.asked().pop() { first.push(n); t.comes(100, 78, 1); }
    assert!((6..30).contains(&first.len()) && first[0] == "p000.png", "{first:?}");
    // At the end others show.
    t.d.handle(Event::Key(Key::End), &mut t.p); t.wait(16);
    let one = t.asked();
    assert!(one.len() == 1 && !first.contains(&one[0]), "{one:?}");
    // It is given up when Files goes on to another folder, and what comes late is not taken for another one.
    t.d.navigate("/home/alice/Album", &mut t.p); t.wait(16);
    assert_eq!(t.asked(), ["", "inside.png"]);
    t.d.navigate(HOME, &mut t.p); t.show(How::Folders);
    assert_eq!(t.asked(), [""]);
    assert_eq!(t.comes(100, 78, 0x12_34_56), Redraw::None);
    assert_eq!(t.dots(0x12_34_56), 0);
}

#[test]
fn a_picture_that_not_everybody_near_may_see_has_its_sign() {
    let mut t = T::new(3);
    t.asked();
    t.p.refuse = Some("p001.png".into());
    t.comes(100, 78, 1);
    // (The refused one was asked for once, and the next one with it.)
    assert_eq!(t.asked(), ["p001.png", "p002.png"]);
    t.comes(100, 78, 1);
    for _ in 0..3 { t.wait(500); }
    assert!(t.asked().is_empty());
}

#[test]
fn they_take_no_more_room_than_there_is() {
    let mut t = T::new(5000);
    t.d.set_verify(false);
    let pixels = |t: &T| t.d.files.small.pixels();
    let mut n = 0;
    for _ in 0..200 {
        while !t.asked().is_empty() { t.comes(100, 78, 1); n += 1; }
        t.d.handle(Event::Key(Key::PageDown), &mut t.p); t.wait(16);
    }
    assert!(n > 600 && pixels(&t) <= 4 << 20 && pixels(&t) > 3 << 20, "{n} read, {} pixels", pixels(&t));
}

#[test]
fn the_arrow_keys_go_through_all_cards() {
    let mut t = T::new(9);
    let at = |t: &T| t.d.files.sel.unwrap();
    let cols = { let w = t.d.wins.iter().find(|w| w.app == App::Files).unwrap().r; aurora_gfx::apps::files_layout(&t.d.files, w.w, w.h, 0.0).cols };
    for (k, want) in [(Key::Down, 0), (Key::Right, 1), (Key::Down, 1 + cols), (Key::Up, 1), (Key::Left, 0), (Key::End, 10), (Key::Home, 0)] {
        t.d.handle(Event::Key(k), &mut t.p); t.wait(16);
        assert_eq!(at(&t), want, "{k:?}");
    }
}
