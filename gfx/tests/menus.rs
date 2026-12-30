//! The bar's menus: the pointer and the keyboard in them, what they do, and that nothing beside them is touched.
use aurora_gfx::menubar::{places, TITLES};
use aurora_gfx::provider::{Found, Item, Provider, Run};
use aurora_gfx::{App, Desktop, Event, Key};
mod common;

/// A home with a folder and a document in it, and what was asked of the system.
#[derive(Default)]
struct Sys { started: Vec<(String, String)>, out: usize }
impl Provider for Sys {
    fn user_name(&self) -> String { "alice".into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { "/home/alice".into() }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, path: &str) -> Result<Vec<Item>, String> {
        let it = |name: &str, folder| Item { name: name.into(), folder, public: false, size: 7, encrypted: false, system: false, changed: 0 };
        Ok(if path == "/home/alice" { vec![it("Work", true), it("list.txt", false)] } else { Vec::new() })
    }
    fn read_text(&mut self, _: &str) -> Result<String, String> { Ok("one\ntwo".into()) }
    fn is_dir(&mut self, _: &str) -> Option<bool> { None }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, _: &str) -> Run { Run::default() }
    fn start_app(&mut self, app: &str, file: &str) -> Result<(), String> { self.started.push((app.into(), file.into())); Ok(()) }
    fn sign_out(&mut self) -> Result<(), String> { self.out += 1; Ok(()) }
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
        self.d.take_damage();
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
    for next in ["Zoom In", "Smooth Edges When Enlarged", "Take Screenshot", "Screenshot of an Area\u{2026}", "Dark Appearance"] {
        t.key(Key::Down);
        assert_eq!(t.chosen(), next);
    }
    t.key(Key::End);
    assert_eq!(t.chosen(), "Screenshot of an Area\u{2026}");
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

/// With nothing open the session ends at once; otherwise it is asked first, and no is no answer.
#[test]
fn signing_out() {
    let mut t = T::new();
    t.pick("Go", "Sign Out");
    assert!(t.p.out == 1 && t.d.locked.is_some() && t.d.toast.is_none());

    let mut t = T::new();
    t.d.surface_new(7, 300, 200, "Letter").unwrap();
    t.d.render();
    t.pick("Go", "Sign Out");
    let note = t.d.toast.clone().expect("a question");
    assert_eq!((note.title.as_str(), note.labels(), t.p.out), ("Sign out?", vec!["Sign Out"], 0));
    assert!(t.d.locked.is_none() && t.d.surface_events.is_empty());
    let b = aurora_gfx::centre::button_rect(aurora_gfx::lock::toast_rect(1280.0, &note), &note.labels(), 0);
    t.d.tick(2_000, &mut t.p);
    t.d.tick(3_000, &mut t.p);
    t.d.render();
    t.click(b.x + b.w / 2.0, b.y + b.h / 2.0);
    assert!(t.p.out == 1 && t.d.locked.is_some());
    assert_eq!(t.d.surface_events, [(7, aurora_gfx::sysabi::SURF_EV_CLOSED, 0, 0)]);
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
                let (name, at) = places(&mut f, app, "Wed 30 Dec  23:59", TITLES.iter().enumerate().map(|(i, t)| (i, (*t).into())).collect(), w);
                assert!(!name.is_empty() && at.windows(2).all(|p| p[0].1.x + p[0].1.w <= p[1].1.x + 0.01), "{} {w} {app}", l.tag);
                assert!(at.iter().all(|m| m.1.x + m.1.w < w / 2.0 - 30.0));
                if w >= 1280.0 { assert_eq!(at.len(), 6, "{} {w} {app}", l.tag); }
            }
        }
    }
    aurora_gfx::theme::set_locale(&aurora_gfx::intl::DEFAULT);
}

/// A program's window is told of the other button and of the Menu key, and shows its own menu (ABI 1.33).
#[test]
fn a_programs_window_has_its_own_menu() {
    use common::System;
    use aurora_gfx::sysabi::{SURF_EV_CLICK, SURF_EV_POINTER, SURF_EV_SPECIAL, SURF_KEY_MENU, SURF_PTR_MENU};
    let p = &mut System;
    let mut d = common::desktop();
    d.surface_new(7, 300, 200, "Letter").expect("a window");
    d.tick(1_000, p);
    let r = d.wins.last().unwrap().r;
    let press = |d: &mut Desktop, x: f32, y: f32| {
        d.surface_events.clear();
        d.handle(Event::Pointer { x: (r.x + x) as i32, y: (r.y + y) as i32 }, &mut System);
        d.handle(Event::Menu, &mut System);
        std::mem::take(&mut d.surface_events)
    };
    let top = aurora_gfx::theme::TITLE_H;
    assert_eq!(press(&mut d, 40.0, top + 30.0), [(7, SURF_EV_POINTER, 40 | 30 << 16, SURF_PTR_MENU)]);
    assert!(d.menu.is_none());
    d.handle(Event::Key(Key::ContextMenu), p);
    assert_eq!(std::mem::take(&mut d.surface_events), [(7, SURF_EV_SPECIAL, SURF_KEY_MENU, 0)]);
    // Its title bar is the desktop's.
    assert!(press(&mut d, 60.0, 10.0).is_empty());
    assert!(d.menu.is_some());
    d.handle(Event::Key(Key::Escape), p);
    // Behind another window it comes to the front by it. While the button is held there is none.
    d.ensure_open(App::Terminal, p);
    let t = d.wins.last().unwrap().r;
    let clear = (20..200).step_by(20).flat_map(|y| (10..290).step_by(20).map(move |x| (x as f32, y as f32))).find(|&(x, y)| !t.contains(r.x + x, r.y + top + y) && r.y + top + y < 640.0);
    let (x, y) = clear.expect("some of it shows");
    assert!(press(&mut d, x, top + y).iter().any(|e| e.1 == SURF_EV_POINTER && e.3 == SURF_PTR_MENU));
    assert_eq!(d.focused(), Some(App::Client(0)));
    d.handle(Event::Button(true), p);
    assert!(d.surface_events.iter().any(|e| e.1 == SURF_EV_CLICK));
    assert!(!press(&mut d, 40.0, top + 30.0).iter().any(|e| e.3 & 0xFF == SURF_PTR_MENU));
}

/// The other button: the menu for what is under the pointer, and the Menu key: for what is chosen.
#[test]
fn the_menu_of_the_other_button() {
    let mut t = T::new();
    let items = |t: &T| t.d.menu.as_ref().map_or(Vec::new(), |m| m.items.iter().map(|i| i.name).collect::<Vec<_>>());
    let go = t.title("Go").unwrap();
    t.at(640.0, 400.0);
    let calm = t.d.back().px.clone();
    t.at(900.0, 500.0);
    t.ev(Event::Menu);
    assert_eq!(items(&t), ["New Text Document", "Home", "Applications", "Software", "Settings", "Dark Appearance"]);
    let m = t.d.menu.as_ref().unwrap();
    assert_eq!((m.panel.x, m.panel.y, m.sel, m.name.as_str()), (900.0, 500.0, None, "Desktop"));
    assert_eq!(t.d.a11y_tree().focused().map(|n| n.name.clone()), Some("Desktop".into()));
    // Another press moves it. In a corner it stays on the screen. A click elsewhere takes it away.
    t.at(1279.0, 799.0);
    t.ev(Event::Menu);
    let r = t.d.menu.as_ref().unwrap_or_else(|| panic!("{:?}", t.d.trace)).panel;
    assert!(r.x + r.w <= 1280.0 && r.y + r.h <= 800.0 && r.x > 900.0, "{r:?}");
    // The bar's menus do not open by the pointer being there.
    t.at(go.0, go.1);
    assert_eq!(items(&t)[1], "Home");
    t.click(640.0, 400.0);
    assert!(t.d.menu.is_none() && t.d.back().px == calm);
    t.at(900.0, 500.0);
    t.ev(Event::Menu);
    let (x, y) = t.row("Home");
    t.click(x, y);
    assert_eq!((t.d.focused(), t.d.files.path.as_str()), (Some(App::Files), "/home/alice"));
    // On a folder and on a file, which it chooses; beside them, for the folder that is open.
    let spot = |t: &T, name: &str| {
        let (r, f) = (t.d.wins.last().unwrap().r, &t.d.files);
        let g = aurora_gfx::apps::files_layout(f, r.w, r.h, f.scroll);
        let s = g.slots.iter().find(|s| f.items[s.item].name == name).unwrap();
        (r.x + s.x + s.w * 0.5, r.y + s.y + s.h * 0.5)
    };
    let (x, y) = spot(&t, "Work");
    t.at(x, y);
    t.ev(Event::Menu);
    assert_eq!(items(&t), ["Open", "Quick Look", "Cut", "Copy", "Copy Path", "Rename\u{2026}", "Move to Trash", "Delete\u{2026}"]);
    assert_eq!((t.d.files.sel.map(|i| t.d.files.items[i].name.as_str()), t.d.menu.as_ref().unwrap().name.as_str()), (Some("Work"), "Work"));
    let (x, y) = spot(&t, "list.txt");
    t.at(x, y);
    t.ev(Event::Menu);
    assert_eq!(items(&t), ["Open", "Quick Look", "Edit in Text Editor", "Cut", "Copy", "Copy Path", "Rename\u{2026}", "Print\u{2026}", "Move to Trash", "Delete\u{2026}"]);
    let (x, y) = t.row("Edit in Text Editor");
    t.click(x, y);
    assert_eq!(t.p.started, [("edit".to_string(), "/home/alice/list.txt".to_string())]);
    // Several stay chosen, and what can be done with one only is not there.
    t.key(Key::Ctrl('a'));
    t.at(x, y);
    let (x, y) = spot(&t, "list.txt");
    t.at(x, y);
    t.ev(Event::Menu);
    assert_eq!((items(&t).contains(&"Rename\u{2026}"), t.d.menu.as_ref().unwrap().name.as_str()), (false, "2 of 2 items chosen"));
    t.key(Key::Escape);
    let r = t.d.wins.last().unwrap().r;
    t.at(r.x + r.w - 30.0, r.y + r.h - 60.0);
    t.ev(Event::Menu);
    assert_eq!(items(&t), ["New Folder\u{2026}", "New Text Document", "Select All", "Copy Path"]);
    assert!(t.d.files.sel.is_none());
    // The keyboard goes through it, around, and the Menu key closes it.
    t.key(Key::Tab);
    t.key(Key::BackTab);
    assert_eq!(t.chosen(), "Copy Path");
    t.key(Key::Right);
    t.key(Key::ContextMenu);
    assert!(t.d.menu.is_none());
    // For what is chosen, with the keyboard in it.
    t.key(Key::Home);
    t.key(Key::ContextMenu);
    assert_eq!((t.d.menu.as_ref().unwrap().name.as_str(), t.chosen().as_str()), ("Work", "Open"));
    t.key(Key::Enter);
    assert_eq!(t.d.files.path, "/home/alice/Work");
    // Title bars have the window's; the button does nothing while the other one is held, nor on the bar.
    t.at(r.x + r.w * 0.6, r.y + 12.0);
    t.ev(Event::Menu);
    assert_eq!(items(&t), ["Minimise", "Maximise", "Left Half", "Right Half", "Move", "Size", "Move to Next Desktop", "Close Window"]);
    t.key(Key::Char('c'));
    t.key(Key::Enter);
    assert_eq!(t.d.focused(), None);
    t.at(640.0, 400.0);
    t.ev(Event::Button(true));
    t.ev(Event::Menu);
    t.ev(Event::Button(false));
    t.at(200.0, 10.0);
    t.ev(Event::Menu);
    assert!(t.d.menu.is_none());
    // The Terminal's.
    t.d.ensure_open(App::Terminal, &mut t.p);
    t.d.print(&["some words".into()]);
    t.key(Key::ContextMenu);
    assert_eq!(items(&t), ["Select All", "Clear"]);
    t.key(Key::Enter);
    t.key(Key::ContextMenu);
    assert_eq!(items(&t), ["Copy", "Select All", "Clear"]);
    t.key(Key::Enter);
    assert!(t.d.trace.iter().any(|l| l.starts_with("clipboard: ") && l.ends_with("from Terminal")), "{:?}", t.d.trace);
    // And it goes with the screen.
    t.key(Key::ContextMenu);
    t.key(Key::Lock);
    assert!(t.d.menu.is_none());
}

/// On a second display it opens there, and nothing of it shows on the first.
#[test]
fn a_menu_on_the_second_display() {
    use aurora_gfx::{compositor::Side, desktop::Out};
    let mut t = T::new();
    t.d.set_outputs(&[Out { w: 640, h: 480, side: Side::Right, of: 0, id: 2, along: 0 }]).unwrap();
    t.d.set_verify(true);
    t.at(1290.0, 300.0);
    let first: Vec<u32> = t.d.back().px.chunks(t.d.back().w).flat_map(|r| r[..1280].to_vec()).collect();
    t.ev(Event::Menu);
    let m = t.d.menu.as_ref().unwrap();
    assert!(m.on == 1 && m.panel.x >= 1280.0 && m.panel.y + m.panel.h <= 480.0, "{:?}", m.panel);
    let now: Vec<u32> = t.d.back().px.chunks(t.d.back().w).flat_map(|r| r[..1280].to_vec()).collect();
    assert!(first == now);
    // Its pixels are handed over as it changes and as it goes, also from a display on the other side.
    for k in [Key::Down, Key::End, Key::Escape] { t.key(k); }
    assert!(t.d.menu.is_none());
    for side in [Side::Left, Side::Above, Side::Below, Side::Right] {
        t.d.set_outputs(&[Out { w: 640, h: 480, side, of: 0, id: 2, along: 0 }]).unwrap();
        t.d.render();
        let (x, y) = match side { Side::Left => (-600.0, 300.0), Side::Above => (300.0, -200.0), Side::Below => (300.0, 1000.0), Side::Right => (1290.0, 300.0) };
        t.at(x, y);
        t.ev(Event::Menu);
        assert_eq!(t.d.menu.as_ref().map(|m| m.on), Some(1), "{side:?}");
        for k in [Key::Down, Key::End, Key::Escape] { t.key(k); }
        assert!(t.d.menu.is_none());
        // Also when something on the first display changes in the same picture.
        t.ev(Event::Menu);
        t.d.handle(Event::Key(Key::Escape), &mut t.p);
        t.key(Key::Notifications);
        assert!(t.d.menu.is_none(), "{side:?}");
        t.key(Key::Notifications);
    }
    t.at(1290.0, 300.0);
    t.ev(Event::Menu);
    let (x, y) = t.row("Settings");
    t.click(x, y);
    assert_eq!(t.d.focused(), Some(App::Settings));
    t.at(1290.0, 300.0);
    t.ev(Event::Menu);
    t.d.set_outputs(&[]).unwrap();
    assert!(t.d.menu.is_none());
}

/// Pictures go to the app that reads them, and it reads what is sent there.
#[test]
fn pictures_open_in_their_app() {
    use aurora_gfx::is_picture;
    for n in ["/a/b.png", "x.JPG", "c.jpeg", "d.Bmp", "e.gif", "png", "f.txt", "/a.png/readme", "", "clip.avi"] { assert_eq!(is_picture(n), pictures::is_picture(n), "{n}"); }
    let (mut d, mut p) = (common::desktop(), Sys::default());
    d.open_file("/home/alice/Pictures/Trip 1.png", &mut p);
    assert_eq!(p.started, [("pictures".to_string(), "/home/alice/Pictures/Trip 1.png".to_string())]);
}

/// A program's own menus on the bar (ABI 1.35): shown while its window is in front, chosen from like the others, and the
/// program is told which item it was and in which of its menus.
#[test]
fn a_program_has_its_menus_on_the_bar() {
    use aurora_gfx::sysabi::SURF_EV_MENU;
    let mut t = T::new();
    t.d.surface_new(7, 400, 200, "Letters").expect("a window");
    t.d.surface_new(8, 300, 200, "Plain").expect("a window");
    let file = "=File\n1\tNew\tCtrl+N\n0\tSave\tCtrl+S\n5\tClose\t\n=Format\n3\tBold\tCtrl+B\n";
    assert_eq!(t.d.surface_menus(9, file).0, "err 2 no such surface");
    assert!(t.d.surface_menus(7, "=File").0.starts_with("err "));
    // Behind another window: nothing to see yet.
    assert_eq!(t.d.surface_menus(7, file), ("ok 1".into(), aurora_gfx::desktop::Redraw::None));
    t.key(Key::CycleWindow(false));
    t.key(Key::Enter);
    let names = |t: &T| -> Vec<String> { let r = t.d.a11y_tree(); r.children.iter().find(|n| n.name == "Bar").unwrap().children.iter().filter(|c| c.role == aurora_gfx::a11y::Role::Menu).map(|c| c.name.clone()).collect() };
    t.at(640.0, 300.0);
    assert_eq!(names(&t), ["File", "Format", "Window", "Help"]);
    assert_eq!(t.d.surface_menus(7, file).0, "ok 1", "the same again is no change");
    let told = |t: &mut T| -> Vec<(u32, i32, i32)> { std::mem::take(&mut t.d.surface_events).into_iter().filter(|e| e.1 == SURF_EV_MENU).map(|e| (e.0, e.2, e.3)).collect() };
    t.pick("File", "New");
    assert_eq!(told(&mut t), [(7, 0, 1)]);
    // By keyboard, over what cannot be chosen.
    t.key(Key::FocusMenus);
    assert_eq!(t.chosen(), "New");
    t.key(Key::Down);
    assert_eq!(t.chosen(), "Close");
    t.key(Key::Right);
    assert_eq!(t.chosen(), "Bold");
    t.key(Key::Enter);
    assert_eq!(told(&mut t), [(7, 1, 1)]);
    assert!(!t.d.trace.iter().any(|l| l.contains("Bold") || l.contains("Format")), "a program's words are not logged");
    // While it is open the program says that something can be chosen now: it stays open. Another menu closes it.
    let (x, y) = t.title("File").unwrap();
    t.click(x, y);
    assert_eq!(t.d.surface_menus(7, &file.replace("0\tSave", "1\tSave")).0, "ok 2");
    t.at(640.0, 500.0);
    let (x, y) = t.row("Save");
    t.click(x, y);
    assert_eq!(told(&mut t), [(7, 1 << 16, 2)]);
    let (x, y) = t.title("Format").unwrap();
    t.click(x, y);
    t.d.surface_menus(7, "=File\n1\tNew\tCtrl+N\n");
    t.at(640.0, 500.0);
    assert!(t.d.menu.is_none());
    assert_eq!(names(&t), ["File", "Window", "Help"]);
    // The other window has none, and neither has this one when it takes them back.
    t.key(Key::CycleWindow(false));
    t.key(Key::Enter);
    assert_eq!((names(&t), t.d.focused().is_some()), (vec!["View".into(), "Go".into(), "Window".into(), "Help".into()], true));
    t.key(Key::CycleWindow(false));
    t.key(Key::Enter);
    t.d.surface_menus(7, "");
    t.at(640.0, 300.0);
    assert_eq!(names(&t), ["View", "Go", "Window", "Help"]);
    // Long words are cut to what fits.
    let long = "m".repeat(48);
    t.d.surface_menus(7, &format!("={long}\n1\t{long}\t{long}\n"));
    t.at(640.0, 301.0);
    t.d.surface_menus(7, &format!("=File\n1\t{long}\t{long}\n"));
    t.at(640.0, 302.0);
    t.key(Key::FocusMenus);
    let m = t.d.menu.as_ref().unwrap();
    assert!(m.panel.w < 520.0 && m.items[0].text.ends_with('\u{2026}') && m.items[0].keys.ends_with('\u{2026}'));
}
