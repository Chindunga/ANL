//! The bar's menus: the pointer and the keyboard in them, what they do, and that nothing beside them is touched.
use aurora_gfx::menubar::{places, TITLES};
use aurora_gfx::provider::{Found, Item, Provider, Run};
use aurora_gfx::{App, Desktop, Event, Key};
mod common;

/// A home with a folder and a document in it, and what was asked of the system.
#[derive(Default)]
struct Sys { started: Vec<(String, String)> }
impl Provider for Sys {
    fn user_name(&self) -> String { "alice".into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { "/home/alice".into() }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, path: &str) -> Result<Vec<Item>, String> {
        let it = |name: &str, folder| Item { name: name.into(), folder, public: false, size: 7, encrypted: false, system: false };
        Ok(if path == "/home/alice" { vec![it("Work", true), it("list.txt", false)] } else { Vec::new() })
    }
    fn read_text(&mut self, _: &str) -> Result<String, String> { Ok("one\ntwo".into()) }
    fn is_dir(&mut self, _: &str) -> Option<bool> { None }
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
        let mut t = T { d: common::desktop(), p: Sys::default() };
        while let Some(a) = t.d.focused() { t.d.close(a); }
        t.d.tick(1_000, &mut t.p);
        t.d.render();
        t.d.set_verify(true);
        t
    }
    /// Draws, and checks that only what was said to change did.
    fn ev(&mut self, e: Event) {
        self.d.handle(e, &mut self.p);
        self.d.render();
        let bad: Vec<&String> = self.d.trace.iter().filter(|t| t.contains("changed outside")).collect();
        assert!(bad.is_empty(), "{e:?}: {bad:?}");
    }
    fn key(&mut self, k: Key) { self.ev(Event::Key(k)); }
    fn at(&mut self, x: f32, y: f32) { self.ev(Event::Pointer { x: x as i32, y: y as i32 }); }
    fn click(&mut self, x: f32, y: f32) { self.at(x, y); self.ev(Event::Button(true)); self.ev(Event::Button(false)); }
    /// Where the bar shows this menu, as the screen reader has it.
    fn title(&self, name: &str) -> Option<(f32, f32)> {
        let t = self.d.a11y_tree();
        t.children.iter().find(|n| n.name == "Bar").and_then(|b| b.children.iter().find(|m| m.name == name)).map(|m| (m.bounds.x + m.bounds.w / 2.0, 16.0))
    }
    fn titles(&self) -> Vec<&'static str> { TITLES.into_iter().filter(|t| self.title(t).is_some()).collect() }
    fn row(&self, name: &str) -> (f32, f32) {
        let m = self.d.menu.as_ref().expect("an open menu");
        let r = m.row(m.items.iter().position(|i| i.text == name).unwrap_or_else(|| panic!("no {name}")));
        (r.x + 40.0, r.y + r.h / 2.0)
    }
    fn pick(&mut self, menu: &str, item: &str) {
        let (x, y) = self.title(menu).expect(menu);
        self.click(x, y);
        let (x, y) = self.row(item);
        self.click(x, y);
        assert!(self.d.menu.is_none());
    }
    fn open(&self) -> Option<&'static str> { self.d.menu.as_ref().map(|m| TITLES[m.title]) }
    fn chosen(&self) -> String { self.d.menu.as_ref().and_then(|m| m.sel.map(|i| m.items[i].text.clone())).unwrap_or_default() }
}

#[test]
fn the_pointer_in_menus() {
    let mut t = T::new();
    assert_eq!(t.titles(), ["File", "View", "Go", "Window", "Help"], "no window, nothing to edit");
    let calm = t.d.back().px.clone();
    let (fx, y) = t.title("File").unwrap();
    let (gx, _) = t.title("Go").unwrap();
    // A click opens it and it stays; beside it others open by themselves, and a click elsewhere closes it.
    t.click(fx, y);
    assert_eq!(t.open(), Some("File"));
    t.at(gx, y);
    assert_eq!(t.open(), Some("Go"));
    t.click(900.0, 500.0);
    assert_eq!(t.open(), None);
    // As does one on its title, and then all looks as before.
    t.click(fx, y);
    t.click(fx, y);
    t.at(640.0, 400.0);
    assert!(t.open().is_none() && t.d.back().px == calm);
    // Held, moved and let go over an item: it is chosen.
    t.at(gx, y);
    t.ev(Event::Button(true));
    let (x, y) = t.row("Home");
    t.at(x, y);
    assert_eq!(t.chosen(), "Home");
    t.ev(Event::Button(false));
    assert_eq!((t.open(), t.d.focused(), t.d.files.path.as_str()), (None, Some(App::Files), "/home/alice"));
    // One that cannot be used does nothing.
    let (x, y) = t.title("File").unwrap();
    t.click(x, y);
    let (x, y) = t.row("Open");
    t.click(x, y);
    assert_eq!((t.open(), t.chosen().as_str()), (Some("File"), ""));
    t.key(Key::Escape);
    assert_eq!((t.open(), t.d.focused()), (None, Some(App::Files)), "Escape closes the menu only");
}

#[test]
fn the_keyboard_in_menus() {
    let mut t = T::new();
    t.key(Key::FocusMenus);
    assert_eq!((t.open(), t.chosen().as_str()), (Some("File"), "New Text Document"));
    let tree = t.d.a11y_tree();
    assert_eq!((tree.count_focused(), tree.focused().unwrap().name.as_str()), (1, "New Text Document"));
    t.key(Key::Left);
    assert_eq!((t.open(), t.chosen().as_str()), (Some("Help"), "Keyboard Shortcuts"));
    t.key(Key::Right);
    t.key(Key::Right);
    assert_eq!((t.open(), t.chosen().as_str()), (Some("View"), "Dark Appearance"));
    // What cannot be used is passed over, around the ends too; a letter goes to the next that begins with it.
    t.key(Key::Down);
    t.key(Key::Down);
    assert_eq!(t.chosen(), "Dark Appearance");
    t.key(Key::End);
    assert_eq!(t.chosen(), "Zoom In");
    t.key(Key::Char('d'));
    let dark = t.d.dark;
    t.key(Key::Enter);
    assert_eq!((t.open(), t.d.dark), (None, !dark));
    // The other keys of the desktop work as ever, and the menu goes.
    t.key(Key::FocusMenus);
    t.key(Key::ToggleFind);
    assert!(t.open().is_none() && t.d.find_open);
    t.key(Key::FocusMenus);
    assert!(t.open().is_some() && !t.d.find_open);
    t.key(Key::FocusMenus);
    assert!(t.open().is_none());
    // The list of keys.
    t.pick("Help", "Keyboard Shortcuts");
    t.key(Key::Down);
    let tree = t.d.a11y_tree();
    assert_eq!((tree.focused().unwrap().name.as_str(), tree.focused().unwrap().value.as_str()), ("The menus on the bar", "Super+F10"));
    t.key(Key::Escape);
    assert!(t.d.a11y_tree().focused().is_none());
}

#[test]
fn what_menus_do() {
    let mut t = T::new();
    t.pick("File", "New Text Document");
    assert_eq!(t.p.started, [("edit".to_string(), String::new())]);
    t.pick("Go", "Home");
    t.key(Key::Right);
    t.key(Key::Right);
    t.pick("Edit", "Copy Path");
    assert!(t.d.trace.iter().any(|l| l == "clipboard: 20 character(s) from Files"), "{:?}", t.d.trace);
    t.d.ensure_open(App::Terminal, &mut t.p);
    t.d.render();
    t.pick("Edit", "Paste");
    assert!(t.d.trace.iter().any(|l| l == "clipboard: pasted into Terminal (20 character(s))"));
    assert!(!t.d.trace.iter().any(|l| l.contains("/home/alice/list.txt")), "what is copied is not logged");
    t.d.term.push("a line".into());
    t.pick("Edit", "Select All");
    t.pick("Edit", "Copy");
    let all = t.d.term.selected().unwrap();
    assert!(all.ends_with("a line") && t.d.trace.iter().any(|l| *l == format!("clipboard: {} character(s) from Terminal", all.chars().count())));
    // The windows, by name.
    t.pick("Window", "Files");
    assert_eq!(t.d.focused(), Some(App::Files));
    t.pick("File", "Open");
    assert_eq!((t.d.focused(), t.d.notes.text.as_str()), (Some(App::Notes), "one\ntwo"));
    t.pick("File", "Edit in Text Editor");
    assert_eq!(t.p.started.last().unwrap().1, "/home/alice/list.txt");
    t.pick("Window", "Maximise");
    t.pick("Window", "Restore");
    t.pick("Window", "Minimise");
    assert_eq!(t.d.focused(), Some(App::Files));
    t.pick("Window", "Notes");
    assert_eq!(t.d.focused(), Some(App::Notes));
    t.pick("Window", "Close Window");
    assert!(!t.d.wins.iter().any(|w| w.app == App::Notes));
    t.pick("Help", "Accessibility");
    assert_eq!((t.d.focused(), t.d.settings.page), (Some(App::Settings), 4));
    t.pick("Go", "Task Manager");
    t.pick("View", "Services");
    assert!(t.d.trace.iter().any(|l| l.starts_with("tasks: services")));
    t.pick("View", "Zoom In");
    t.pick("View", "Actual Size");
}

#[test]
fn programs_have_menus_of_their_own() {
    let mut t = T::new();
    t.d.surface_new(7, 300, 200, "Letter").unwrap();
    t.d.render();
    assert_eq!(t.titles(), ["View", "Go", "Window", "Help"]);
    let (x, y) = t.title("Window").unwrap();
    t.click(x, y);
    let m = t.d.menu.as_ref().unwrap();
    assert!(m.items.iter().any(|i| i.text == "Letter" && i.tick) && m.items.iter().all(|i| i.name != "Letter"));
    assert!(m.items.iter().any(|i| i.text == "Maximise" && !i.on), "its size is fixed");
    // The program goes, and the menu made for it.
    t.d.surface_gone(7);
    t.d.render();
    assert!(t.d.menu.is_none());
    // The screen is locked: so does any menu.
    let (x, y) = t.title("Go").unwrap();
    t.click(x, y);
    t.key(Key::Lock);
    assert!(t.d.menu.is_none());
}

#[test]
fn menus_fit_beside_the_clock() {
    let mut f = common::fonts();
    for l in aurora_gfx::intl::LOCALES.iter() {
        aurora_gfx::theme::set_locale(l);
        for w in [640.0, 800.0, 1024.0, 1280.0, 3840.0] {
            for app in ["Files", "A very long name of a letter that nobody would ever write.txt (edited)"] {
                let (name, at) = places(&mut f, app, "Wed 30 Dec  23:59", &[0, 1, 2, 3, 4, 5], w);
                assert!(!name.is_empty() && at.windows(2).all(|p| p[0].1.x + p[0].1.w <= p[1].1.x + 0.01), "{} {w} {app}", l.tag);
                assert!(at.iter().all(|m| m.1.x + m.1.w < w / 2.0 - 30.0));
                if w >= 1280.0 { assert_eq!(at.len(), 6, "{} {w} {app}", l.tag); }
            }
        }
    }
    aurora_gfx::theme::set_locale(&aurora_gfx::intl::DEFAULT);
}
