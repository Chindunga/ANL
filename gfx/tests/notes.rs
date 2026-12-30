//! Notes and the app that edits its document: the button starts it, and Notes shows what is saved.
use aurora_gfx::provider::{Found, Item, Provider, Run};
use aurora_gfx::{App, Event, Key};
mod common;

/// A system with one document, and what it was asked to start.
#[derive(Default)]
struct Notes { text: String, reads: usize, started: Vec<(String, String)>, why: Option<&'static str>, asked: Vec<String>, shut: bool }
impl Provider for Notes {
    fn user_name(&self) -> String { "alice".into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { "/home/alice".into() }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, _: &str) -> Result<Vec<Item>, String> { Ok(Vec::new()) }
    fn read_text(&mut self, _: &str) -> Result<String, String> { self.reads += 1; if self.shut { return Err("no such file or folder".into()); } Ok(self.text.clone()) }
    fn is_dir(&mut self, _: &str) -> Option<bool> { None }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, _: &str) -> Run { Run::default() }
    fn start_app(&mut self, app: &str, file: &str) -> Result<(), String> {
        self.started.push((app.into(), file.into()));
        self.why.map_or(Ok(()), |w| Err(w.into()))
    }
    fn opener(&mut self, ending: &str) -> Option<String> { self.asked.push(ending.into()); (ending == "zip").then(|| "archive".into()) }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
}

#[test]
fn notes_follows_the_editor() {
    let (mut d, mut p) = (common::desktop(), Notes { text: "one".into(), ..Default::default() });
    d.tick(1_000, &mut p);
    d.open_file("/home/alice/list.txt", &mut p);
    let r = d.wins.last().unwrap().r;
    let b = aurora_gfx::printsheet::edit_button(r.w);
    for down in [true, false] {
        d.handle(Event::Pointer { x: (r.x + b.x + 10.0) as i32, y: (r.y + b.y + 10.0) as i32 }, &mut p);
        d.handle(Event::Button(down), &mut p);
    }
    d.handle(Event::Key(Key::Ctrl('e')), &mut p);
    let it = ("edit".to_string(), "/home/alice/list.txt".to_string());
    assert_eq!(p.started, [it.clone(), it]);
    // Nothing is read until the editor has shown something, and then once, a moment later.
    d.tick(1_100, &mut p);
    assert_eq!(p.reads, 1);
    d.surface_new(4, 300, 200, "list.txt").unwrap();
    p.text = "one\ntwo".into();
    for _ in 0..5 { d.surface_commit(4); }
    d.tick(1_200, &mut p);
    assert_eq!((p.reads, d.next_wake() <= 1_800), (1, true));
    d.tick(1_800, &mut p);
    d.tick(9_000, &mut p);
    assert_eq!((p.reads, d.notes.text.as_str()), (2, "one\ntwo"));
    // Saved while closing.
    p.text = "three".into();
    d.surface_gone(4);
    d.tick(9_700, &mut p);
    assert_eq!((p.reads, d.notes.text.as_str()), (3, "three"));
    // It is over: other programs' pictures read nothing.
    d.surface_new(5, 300, 200, "Clock").unwrap();
    d.surface_commit(5);
    d.tick(20_000, &mut p);
    assert_eq!(p.reads, 3);
    // An editor that does not start is told, and nothing waits for it.
    p.why = Some("no");
    d.surface_gone(5);
    d.ensure_open(App::Notes, &mut p);
    d.handle(Event::Key(Key::Ctrl('e')), &mut p);
    d.surface_new(6, 300, 200, "Clock").unwrap();
    d.surface_commit(6);
    d.tick(30_000, &mut p);
    assert_eq!((p.started.len(), p.reads), (3, 3));
}

#[test]
fn a_file_is_opened_by_the_app_for_its_kind() {
    let (mut d, mut p) = (common::desktop(), Notes::default());
    for f in ["/a/b.zip", "/a/B.ZIP", "/a/x.png", "/a/y.mp3", "/a/z.txt", "/a.zip/plain", "/a/.zip", "/a/c.csv"] { d.open_file(f, &mut p); }
    let started = |a: &str, f: &str| (a.to_string(), f.to_string());
    assert_eq!(p.started, [started("archive", "/a/b.zip"), started("archive", "/a/B.ZIP"), started("pictures", "/a/x.png")]);
    // What the system opens itself is not asked for, and what nobody opens is shown in Notes.
    assert_eq!((p.asked, p.reads, d.notes.path.as_str()), (vec!["zip".to_string(), "zip".into(), "csv".into()], 4, "/a/c.csv"));
}

/// Why a document cannot be read is no document: it is not printed or copied, and gone when there is one.
#[test]
fn what_cannot_be_read_is_not_printed() {
    let (mut d, mut p) = (common::desktop(), Notes { shut: true, ..Default::default() });
    d.tick(1_000, &mut p);
    d.open_file("/home/alice/list.txt", &mut p);
    let printed = |d: &mut aurora_gfx::Desktop, p: &mut Notes| {
        d.handle(Event::Key(Key::Ctrl('p')), p);
        let open = d.sheet.is_some();
        if open { d.handle(Event::Key(Key::Escape), p); }
        open
    };
    assert!(d.notes.unread && d.notes.text.contains("no such file") && d.notes.document().is_none());
    assert!(!printed(&mut d, &mut p));
    // Edit is where Print would be: an editor can make what is not there.
    let r = d.wins.last().unwrap().r;
    let b = aurora_gfx::printsheet::title_button(r.w);
    for down in [true, false] {
        d.handle(Event::Pointer { x: (r.x + b.x + 10.0) as i32, y: (r.y + b.y + 10.0) as i32 }, &mut p);
        d.handle(Event::Button(down), &mut p);
    }
    assert_eq!(p.started, [("edit".to_string(), "/home/alice/list.txt".to_string())]);
    // Saved there, it is a document. (Also one without a word, whose text is as empty as none.)
    d.surface_new(4, 300, 200, "list.txt").unwrap();
    (p.shut, p.text) = (false, String::new());
    d.surface_commit(4);
    d.tick(1_100, &mut p);
    d.tick(1_800, &mut p);
    assert!(!d.notes.unread && d.notes.document() == Some("/home/alice/list.txt"));
    d.surface_gone(4);
    assert!(printed(&mut d, &mut p));
}
