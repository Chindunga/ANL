//! Every control of the system's own windows by keyboard and for the screen reader: Tab comes to each of them and back
//! to the first, each has a name and is outlined where it is, and there is nothing to click that is not one of them.
use aurora_gfx::a11y::{Node, Role, DISABLED, SELECTED, UNLOGGED};
use aurora_gfx::provider::{ElevateReq, MediaCtl, PromptReq};
use aurora_gfx::theme::TITLE_H;
use aurora_gfx::{App, Desktop, Event, Key};
mod common;
use common::fonts;
#[path = "common/full.rs"]
mod full;
use full::Full;

fn start(p: &mut Full) -> Desktop { Desktop::new(1280, 800, fonts(), p, Vec::new(), "08:30".into()) }
fn key(d: &mut Desktop, p: &mut Full, k: Key) { d.handle(Event::Key(k), p); d.render(); }
fn click(d: &mut Desktop, p: &mut Full, x: f32, y: f32) {
    d.handle(Event::Pointer { x: x as i32, y: y as i32 }, p);
    d.handle(Event::Button(true), p);
    d.handle(Event::Button(false), p);
}
/// What the keyboard is on.
fn on(d: &Desktop) -> Node { let t = d.a11y_tree(); assert_eq!(t.count_focused(), 1, "{:#?}", t.lines()); t.focused().expect("focus").clone() }
fn window(d: &Desktop, app: App) -> Node { let r = d.wins.iter().find(|w| w.app == app).expect("open").r; d.a11y_tree().children.into_iter().find(|n| n.role == Role::Window && n.bounds == r).expect("its node") }
/// Goes on with Tab to the control of that name.
fn tab_to(d: &mut Desktop, p: &mut Full, name: &str) { for _ in 0..40 { if on(d).name == name { return; } key(d, p, Key::Tab); } panic!("no way to {name}: {:#?}", d.a11y_tree().lines()) }

fn leaves<'a>(n: &'a Node, out: &mut Vec<&'a Node>) { if n.children.is_empty() { out.push(n) } else { for c in &n.children { leaves(c, out) } } }

/// Looks at the window in front: Tab goes round all that can be used in it, and a click beside the controls does nothing.
fn check(d: &mut Desktop, p: &mut Full, what: &str) {
    let app = d.focused().expect("a window");
    let w = window(d, app);
    let r = w.bounds;
    // Round: each control once, and back. Tabs, lists and rows of choices are one control each.
    let rows = matches!(what, "Appearance" | "Accessibility");
    let groups = |n: &Node| {
        let usable = |tab: bool| n.children.iter().filter(|c| c.role != Role::Status && c.states & DISABLED == 0 && (c.role == Role::Tab) == tab).count();
        usable(true).min(1) + if rows { usable(false).min(1) } else { usable(false) }
    };
    let first = on(d);
    let mut names = vec![first.name.clone()];
    for _ in 0..60 {
        key(d, p, Key::Tab);
        let n = on(d);
        assert!(!n.name.is_empty(), "{what}: a control without a name: {n:?}");
        assert!(n.bounds.w > 0.0 && n.bounds.x >= r.x && n.bounds.y >= r.y && n.bounds.x + n.bounds.w <= r.x + r.w && n.bounds.y + n.bounds.h <= r.y + r.h, "{what}: {n:?} is not in {r:?}");
        if n.name == first.name && n.role == first.role { break; }
        names.push(n.name);
    }
    assert_eq!(names.len(), groups(&window(d, app)), "{what}: Tab came to {names:?}, there are {:#?}", window(d, app).lines());
    let forth = names.len();
    key(d, p, Key::BackTab);
    assert_eq!(on(d).name, names[forth - 1], "{what}: Shift+Tab goes the other way");
    key(d, p, Key::Tab);
    // Appearance has rows of pictures and colours; a row is one control, which Left and Right change.
    if what == "Appearance" { return; }
    // The rest of the window does nothing.
    let w = window(d, app);
    let mut all = Vec::new();
    leaves(&w, &mut all);
    all.retain(|n| n.role != Role::Status && !(n.role == Role::List));
    p.asked.clear();
    d.media_requests.clear();
    d.trace.clear();
    let (mut y, mut tried) = (r.y + 3.0, 0);
    while y < r.y + r.h - 20.0 {
        let mut x = r.x + 8.0;
        while x < r.x + r.w - 8.0 {
            let title = y < r.y + TITLE_H;
            if !(title && x > r.x + r.w - 100.0) && !all.iter().any(|n| n.bounds.contains(x, y)) {
                click(d, p, x, y);
                tried += 1;
                d.trace.retain(|t| !t.starts_with("wm: "));
                assert!(d.trace.is_empty() && p.asked.is_empty() && d.media_requests.is_empty(), "{what}: ({}, {}) is no control and does {:?} {:?}", x - r.x, y - r.y, d.trace, p.asked);
            }
            x += 13.0;
        }
        y += 9.0;
    }
    assert!(tried > 100, "{what}: all of it is controls ({tried})");
}

#[test]
fn every_control_of_every_window() {
    let p = &mut Full::default();
    let mut d = start(p);
    d.navigate("/home/alice/Documents", p);
    d.ensure_open(App::Files, p);
    check(&mut d, p, "Files");
    d.navigate("/home/alice", p);
    for _ in 0..3 { key(&mut d, p, Key::Down); }
    check(&mut d, p, "Files with a file chosen");
    d.close(App::Files);
    d.open_file("/home/alice/letter.txt", p);
    check(&mut d, p, "Notes");
    d.close(App::Notes);
    d.ensure_open(App::Player, p);
    check(&mut d, p, "Player");
    d.close(App::Player);
    d.ensure_open(App::Settings, p);
    for page in ["About", "Permissions", "Appearance", "Status", "Accessibility", "Backups", "Wi-Fi"] {
        assert!(window(&d, App::Settings).children.iter().any(|n| n.role == Role::Tab && n.name == page && n.states & SELECTED != 0));
        check(&mut d, p, page);
        key(&mut d, p, Key::SwitchTab(false));
    }
    d.close(App::Settings);
    d.ensure_open(App::Software, p);
    for tab in ["Browse", "Installed", "History"] {
        check(&mut d, p, tab);
        key(&mut d, p, Key::SwitchTab(false));
    }
    for (name, down) in [("paint", 0), ("sketch", 1), ("tunes", 2)] {
        for _ in 0..down { key(&mut d, p, Key::Down); }
        key(&mut d, p, Key::Enter);
        assert!(on(&d).value.starts_with(name), "{:?}", on(&d));
        check(&mut d, p, name);
        key(&mut d, p, Key::Escape);
        key(&mut d, p, Key::Home);
    }
    d.close(App::Software);
    key(&mut d, p, Key::TaskManager);
    d.ensure_open(App::Terminal, p);
    d.ensure_open(App::TaskManager, p);
    for view in ["Windows", "Processes", "Performance", "Services"] {
        check(&mut d, p, view);
        key(&mut d, p, Key::Down);
        if view != "Performance" { check(&mut d, p, &format!("{view} with one chosen")); }
        key(&mut d, p, Key::SwitchTab(false));
    }
}

#[test]
fn what_a_key_does_on_a_control() {
    let p = &mut Full::default();
    let mut d = start(p);
    // Files: a place, the folder above, the way back.
    d.navigate("/home/alice/Documents", p);
    d.ensure_open(App::Files, p);
    tab_to(&mut d, p, "Enclosing Folder");
    key(&mut d, p, Key::Enter);
    assert_eq!(d.files.path, "/home/alice");
    d.navigate("/home/alice/Documents", p);
    tab_to(&mut d, p, "Home");
    key(&mut d, p, Key::Char(' '));
    assert_eq!(d.files.path, "/home/alice", "the way to the folder is a control");
    // Settings > Permissions: the switch, and the choice for everyone.
    d.ensure_open(App::Settings, p);
    key(&mut d, p, Key::Left);
    assert_eq!(on(&d).name, "About", "no farther than the first tab");
    key(&mut d, p, Key::Right);
    assert_eq!((on(&d).role, on(&d).name.as_str()), (Role::Tab, "Permissions"));
    let first = window(&d, App::Settings).children.iter().find(|n| n.role == Role::CheckBox).expect("a switch").name.clone();
    tab_to(&mut d, p, &first);
    key(&mut d, p, Key::Char(' '));
    tab_to(&mut d, p, &format!("{first} for everyone"));
    key(&mut d, p, Key::Enter);
    assert_eq!(p.asked, ["paint 1 false", "everyone paint 1 1"]);
    // Software: a row by the arrows, then what the sheet offers; Remove takes a key of its own.
    p.asked.clear();
    d.ensure_open(App::Software, p);
    key(&mut d, p, Key::Down);
    assert_eq!(on(&d).name, "sketch");
    key(&mut d, p, Key::Enter);
    tab_to(&mut d, p, "Only for me");
    key(&mut d, p, Key::Right);
    assert_eq!(on(&d).name, "For everyone");
    tab_to(&mut d, p, "Install");
    key(&mut d, p, Key::Enter);
    assert_eq!(p.asked, ["install sketch true"]);
    // Typing searches from anywhere; a letter goes to the field, Down to what was found.
    tab_to(&mut d, p, "Sort");
    key(&mut d, p, Key::Char('t'));
    key(&mut d, p, Key::Char('u'));
    assert_eq!((on(&d).role, on(&d).value.as_str()), (Role::TextField, "tu"));
    key(&mut d, p, Key::Enter);
    assert!(on(&d).value.starts_with("tunes"));
    key(&mut d, p, Key::Escape);
    // Task Manager: end a process, asked twice.
    p.asked.clear();
    key(&mut d, p, Key::TaskManager);
    key(&mut d, p, Key::SwitchTab(false));
    key(&mut d, p, Key::Down);
    key(&mut d, p, Key::Down);
    assert_eq!(on(&d).name, "prog2");
    tab_to(&mut d, p, "End process");
    key(&mut d, p, Key::Enter);
    assert_eq!((on(&d).name.as_str(), p.asked.len()), ("Confirm end", 0));
    key(&mut d, p, Key::Enter);
    assert_eq!(p.asked, ["end 2"]);
    tab_to(&mut d, p, "Next page");
    key(&mut d, p, Key::Enter);
    assert!(!window(&d, App::TaskManager).children.iter().any(|n| n.name == "Previous page" && n.states & DISABLED != 0), "the second page");
    // The player's button.
    d.ensure_open(App::Player, p);
    key(&mut d, p, Key::Enter);
    assert_eq!(d.media_requests, [MediaCtl::Toggle]);
}

#[test]
fn the_outline_is_where_the_keyboard_is() {
    let p = &mut Full::default();
    let mut d = start(p);
    d.ensure_open(App::Settings, p);
    let look = |d: &mut Desktop| { d.render(); d.wins.iter().find(|w| w.app == App::Settings).and_then(|w| w.body()).expect("drawn").px.clone() };
    let plain = look(&mut d);
    key(&mut d, p, Key::Tab);
    let n = on(&d);
    let (r, body) = (d.wins.last().unwrap().r, look(&mut d));
    assert!(plain != body);
    // Only around the control.
    let w = r.w as usize;
    let (x, y) = (n.bounds.x - r.x, n.bounds.y - r.y);
    for (i, _) in plain.iter().zip(&body).enumerate().filter(|(_, (a, b))| a != b) {
        let (px, py) = ((i % w) as f32, (i / w) as f32);
        assert!(px >= x - 6.0 && px <= x + n.bounds.w + 6.0 && py >= y - 6.0 && py <= y + n.bounds.h + 6.0, "({px}, {py}) changed, {n:?}");
    }
    // Behind another window, and with the pointer, there is none.
    d.ensure_open(App::Terminal, p);
    assert!(look(&mut d) == plain, "it stays when another window has the keyboard");
    d.ensure_open(App::Settings, p);
    assert!(look(&mut d) == body);
    click(&mut d, p, r.x + r.w * 0.5, r.y + r.h - 12.0);
    assert!(look(&mut d) == plain, "it stays with the pointer");
}

#[test]
fn the_reader_says_where_it_is_once_and_what_came_of_it() {
    let p = &mut Full::default();
    let mut d = start(p);
    d.access.reader = true;
    let said = |d: &mut Desktop| -> Vec<String> { d.trace.drain(..).filter_map(|t| t.strip_prefix("reader: ").map(String::from)).collect() };
    key(&mut d, p, Key::TaskManager);
    assert_eq!(said(&mut d), ["Task Manager, window", "Windows, tab, selected, 1 of 4", "Files, list item, 1 of 2"]);
    key(&mut d, p, Key::SwitchTab(false));
    key(&mut d, p, Key::Down);
    said(&mut d);
    // Its numbers change all the time and are not said again for that.
    for t in 1..5 { d.tick(t * 1000, p); }
    assert_eq!(said(&mut d), [""; 0]);
    key(&mut d, p, Key::Down);
    assert_eq!(said(&mut d), ["prog2, list item, PID 2, alice, ready, 5 ms of CPU, selected, 2 of 30"]);
    key(&mut d, p, Key::Enter);
    assert_eq!(said(&mut d), ["End PID 2? Confirm to proceed."]);
    assert_eq!(d.caption, "End PID 2? Confirm to proceed.");
    key(&mut d, p, Key::Enter);
    assert_eq!(said(&mut d), ["Ended process 2", "Processes, list"]);
    // What a document says is said and not logged.
    d.open_file("/home/alice/letter.txt", p);
    d.tick(6000, p);
    assert_eq!(said(&mut d), ["Notes, window".to_string(), format!("letter.txt, text field, 1 of 3{UNLOGGED}letter.txt, text field, Dear Ada, 1 of 3")]);
    key(&mut d, p, Key::Down);
    assert!(d.caption.contains("all is well"));
    said(&mut d);
    // A program's question: who asks for what, then the answer the keyboard is at. The words of the program are not logged.
    p.question = Some(PromptReq { app: "paint".into(), perm: 1, what: "/home/alice/x".into() });
    d.tick(7000, p);
    let s = said(&mut d);
    assert!(s[0].starts_with("paint asks for ") && s[0].contains(UNLOGGED) && !s[0].split(UNLOGGED).next().unwrap().contains("/home"), "{s:?}");
    assert_eq!(s.len(), 2);
    key(&mut d, p, Key::Escape);
    assert_eq!(p.asked.pop().as_deref(), Some("Deny"));
    p.rights = Some(ElevateReq { program: "tool".into(), pid: 9, user: "alice".into(), reason: "to help".into() });
    d.tick(8000, p);
    said(&mut d);
    key(&mut d, p, Key::Char('9'));
    key(&mut d, p, Key::Enter);
    let s = said(&mut d);
    assert!(s.iter().any(|l| l == "wrong PIN") && !s.concat().contains('9'), "{s:?}");
}

#[test]
fn notifications_networks_and_the_sign_in_screen() {
    let p = &mut Full::default();
    let mut d = start(p);
    // Nothing yet: the keyboard is at the switch.
    key(&mut d, p, Key::Notifications);
    assert_eq!((on(&d).role, on(&d).name.as_str()), (Role::CheckBox, "Do Not Disturb"));
    key(&mut d, p, Key::Notifications);
    for i in 0..12 { d.notify(&format!("Note {i}"), "text", true); }
    key(&mut d, p, Key::Notifications);
    assert_eq!(on(&d).name, "Note 11", "the newest");
    key(&mut d, p, Key::End);
    let n = on(&d);
    let panel = d.a11y_tree().find(Role::Dialog, "Notifications").expect("open").bounds;
    assert!(n.name == "Note 0" && n.bounds.h < 80.0 && n.bounds.y + n.bounds.h <= panel.y + panel.h, "{n:?}");
    key(&mut d, p, Key::Home);
    key(&mut d, p, Key::Tab);
    assert_eq!(on(&d).name, "Clear");
    key(&mut d, p, Key::Enter);
    assert_eq!(on(&d).name, "Do Not Disturb");
    assert!(!d.a11y_tree().lines().concat().contains("Note 3"));
    key(&mut d, p, Key::Escape);
    assert!(d.a11y_tree().find(Role::Dialog, "Notifications").is_none());
    // The Wi-Fi menu: leaving the network is below the networks.
    let bar = d.a11y_tree();
    let go = bar.find(Role::Menu, "Go").expect("a menu").bounds;
    click(&mut d, p, go.x + 4.0, go.y + 10.0);
    let row = d.a11y_tree().find(Role::MenuItem, "Wi-Fi Networks").expect("in Go").bounds;
    click(&mut d, p, row.x + 9.0, row.y + 9.0);
    for _ in 0..5 { key(&mut d, p, Key::Down); }
    assert_eq!(on(&d).name, "Disconnect");
    key(&mut d, p, Key::Enter);
    assert_eq!(p.asked, ["leave"]);
    key(&mut d, p, Key::Escape);
    // The sign-in screen: the field, then sleep, restart and shut down; typing goes back to the field.
    d.lock("test", p);
    p.asked.clear();
    let mut names = Vec::new();
    for _ in 0..4 { names.push(on(&d).name); key(&mut d, p, Key::Tab); }
    assert_eq!(names[1..], ["Sleep", "Restart", "Shut Down"]);
    assert_eq!(on(&d).role, Role::TextField);
    key(&mut d, p, Key::Down);
    key(&mut d, p, Key::Right);
    key(&mut d, p, Key::Char('5'));
    let n = on(&d);
    assert_eq!((n.role, n.value.as_str()), (Role::TextField, "1 character"));
    assert!(p.asked.is_empty());
    key(&mut d, p, Key::Down);
    key(&mut d, p, Key::Enter);
    assert_eq!(p.asked, ["Sleep"]);
}

/// A key that is held types and moves on, but presses a button once, asks once, and confirms nothing.
#[test]
fn held_keys() {
    let p = &mut Full::default();
    let mut d = start(p);
    let held = |d: &mut Desktop, p: &mut Full, k: Key, n: usize| { key(d, p, k); for _ in 1..n { d.handle(Event::Held(k), p); d.render(); } };
    key(&mut d, p, Key::TaskManager);
    key(&mut d, p, Key::SwitchTab(false));
    held(&mut d, p, Key::Down, 5);
    assert_eq!(on(&d).name, "prog5");
    tab_to(&mut d, p, "End process");
    held(&mut d, p, Key::Enter, 20);
    assert_eq!((on(&d).name.as_str(), p.asked.len()), ("Confirm end", 0), "held Enter confirmed what it asked");
    key(&mut d, p, Key::Enter);
    assert_eq!(p.asked, ["end 5"]);
    p.asked.clear();
    key(&mut d, p, Key::SwitchTab(false));
    key(&mut d, p, Key::SwitchTab(false));
    key(&mut d, p, Key::Down);
    held(&mut d, p, Key::Char('s'), 9);
    assert!(p.asked.is_empty(), "{:?}", p.asked);
    // In text it types, and deletes; a command is run once.
    d.ensure_open(App::Terminal, p);
    held(&mut d, p, Key::Char('a'), 4);
    assert_eq!(on(&d).value, "4 characters");
    held(&mut d, p, Key::Backspace, 3);
    assert_eq!(on(&d).value, "1 character");
    p.ran = 0;
    held(&mut d, p, Key::Enter, 5);
    assert_eq!(p.ran, 1);
    held(&mut d, p, Key::CloseWindow, 5);
    assert!(d.wins.iter().any(|w| w.app == App::TaskManager), "it closed more than one window");
    // On the sign-in screen: the field, and never the power buttons.
    d.lock("test", p);
    held(&mut d, p, Key::Char('5'), 3);
    assert_eq!(on(&d).value, "3 characters");
    held(&mut d, p, Key::Down, 3);
    held(&mut d, p, Key::Enter, 6);
    assert_eq!(p.asked, ["Sleep"]);
}
