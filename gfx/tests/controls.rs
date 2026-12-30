//! Every control of the system's own windows by keyboard and for the screen reader: Tab comes to each of them and back
//! to the first, each has a name and is outlined where it is, and there is nothing to click that is not one of them.
use aurora_gfx::a11y::{Node, Role, DISABLED, SELECTED, CHECKED, UNLOGGED};
use aurora_gfx::provider::{ElevateReq, MediaCtl, MediaInfo, PromptReq};
use aurora_gfx::theme::TITLE_H;
use aurora_gfx::{App, Desktop, Event, Key, MediaTick};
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
            let buttons = if d.locale.rtl { x < r.x + 100.0 } else { x > r.x + r.w - 100.0 };
            if !(title && buttons) && !all.iter().any(|n| n.bounds.contains(x, y)) {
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
fn every_control_of_every_window() { every_control(false) }

/// The same where the language runs from the right (the words stay English, so the names are those above).
#[test]
fn every_control_of_every_window_from_the_right() { every_control(true) }

fn every_control(right: bool) {
    let p = &mut Full::default();
    let mut d = start(p);
    d.locale.rtl = right;
    d.navigate("/home/alice/Documents", p);
    d.ensure_open(App::Files, p);
    check(&mut d, p, "Files");
    d.navigate("/home/alice", p);
    for _ in 0..3 { key(&mut d, p, Key::Down); }
    check(&mut d, p, "Files with a file chosen");
    // While it copies there is a button that ends that.
    d.files.sel = Some(2);
    key(&mut d, p, Key::Ctrl('c'));
    key(&mut d, p, Key::Ctrl('v'));
    d.tick(400, p);
    check(&mut d, p, "Files, copying");
    tab_to(&mut d, p, "Stop");
    assert_eq!(on(&d).value, "1.0 MB / 4.0 MB");
    key(&mut d, p, Key::Enter);
    assert!(p.asked.last().unwrap() == "stop" && window(&d, App::Files).children.iter().any(|n| n.name == "Stop" && n.states & DISABLED != 0));
    d.tick(800, p);
    assert!(window(&d, App::Files).children.iter().all(|n| n.name != "Stop"));
    d.close(App::Files);
    d.open_file("/home/alice/letter.txt", p);
    check(&mut d, p, "Notes");
    d.close(App::Notes);
    d.ensure_open(App::Player, p);
    check(&mut d, p, "Player");
    d.close(App::Player);
    d.open_media("/public/song.mp3", p);
    check(&mut d, p, "Player, with a song");
    d.close(App::Player);
    d.ensure_open(App::Settings, p);
    for page in ["About", "Status", "Appearance", "Accessibility", "Region", "Wi-Fi", "Printers", "Permissions", "Backups"] {
        assert!(window(&d, App::Settings).children.iter().any(|n| n.role == Role::Tab && n.name == page && n.states & SELECTED != 0));
        check(&mut d, p, page);
        key(&mut d, p, Key::SwitchTab(false));
    }
    // Backups that are off: a disk and a passphrase, which is not told.
    p.config.push(("backups-off".into(), String::new()));
    key(&mut d, p, Key::SwitchTab(true));
    check(&mut d, p, "Backups, off");
    // The disk that has some is chosen first; the other one's passphrase is new, and typed twice.
    while on(&d).name != "vault" { key(&mut d, p, Key::Tab); }
    key(&mut d, p, Key::Up);
    assert_eq!(on(&d).name, "stick");
    while on(&d).name != "Passphrase" { key(&mut d, p, Key::Tab); }
    for c in "correct".chars() { key(&mut d, p, Key::Char(c)); }
    let said = format!("{:?}", window(&d, App::Settings));
    assert!(!said.contains("correct") && said.contains("The same again") && said.contains("At least 8 characters."), "{said}");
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
    // The system itself: as it is, with a newer one here, and waiting for the restart.
    for (state, offers, back) in [("", None, false), ("newer", Some("Update"), false), ("waits", Some("Restart"), true)] {
        p.config.push(("system".into(), state.into()));
        d.ensure_open(App::Software, p);
        key(&mut d, p, Key::SwitchTab(false));
        for c in "auro".chars() { key(&mut d, p, Key::Char(c)); }
        check(&mut d, p, "the system in the list");
        key(&mut d, p, Key::Enter);
        let all = window(&d, App::Software).children.clone();
        let has = |n: &str| all.iter().any(|c| c.role == Role::Button && c.name == n);
        assert!(!has("Open") && !has("Remove") && !has("Install") && has("Keep 0.9.0") == back, "{state}: {all:?}");
        assert!(["Update", "Restart"].iter().all(|n| has(n) == (offers == Some(*n))), "{state}: {all:?}");
        assert!(!all.iter().any(|c| c.name.contains("asks for access") || c.name == "Only for me"), "{state}: {all:?}");
        check(&mut d, p, "the system's sheet");
        p.asked.clear();
        if offers.is_some() { tab_to(&mut d, p, offers.unwrap()); }
        key(&mut d, p, Key::Enter);
        assert_eq!(p.asked, match state { "newer" => vec!["install system true"], "waits" => vec!["Restart"], _ => vec![] });
        if state == "newer" {
            p.asked.clear();
            tab_to(&mut d, p, "Update all (2)");
            key(&mut d, p, Key::Enter);
            assert_eq!(p.asked, ["install paint true", "install system true"], "the system last");
        }
        d.close(App::Software);
    }
    p.config.clear();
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
    for (k, name) in [(Key::Right, "Status"), (Key::Down, "Appearance"), (Key::End, "Backups"), (Key::Up, "Permissions")] {
        key(&mut d, p, k);
        assert_eq!((on(&d).role, on(&d).name.as_str()), (Role::Tab, name));
    }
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
    // The update server under the list of what is installed: asked now, and what it does shows by itself.
    p.asked.clear();
    tab_to(&mut d, p, "Browse");
    key(&mut d, p, Key::Right);
    tab_to(&mut d, p, "Check now");
    assert_eq!(on(&d).value, "updates.example, asked 5 min ago");
    key(&mut d, p, Key::Enter);
    d.tick(5_000, p);
    assert_eq!((p.asked.as_slice(), on(&d).value.as_str()), (&["check".to_string()][..], "updates.example, asking for the list"));
    // What is installed by itself: an administrator goes through the choices.
    p.asked.clear();
    tab_to(&mut d, p, "Automatic: Off");
    for (k, (wants, says)) in [("programs", "Automatic: Programs"), ("all", "Automatic: All"), ("off", "Automatic: Off")].into_iter().enumerate() {
        key(&mut d, p, Key::Enter);
        d.tick(6_000 + 1_000 * k as u64, p);
        assert_eq!((p.asked.last().unwrap().as_str(), on(&d).name.as_str()), (&*format!("set auto-update {wants}"), says));
    }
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
fn the_player_goes_where_it_is_taken() {
    let p = &mut Full::default();
    let mut d = start(p);
    d.ensure_open(App::Player, p);
    // With nothing open there is nowhere to go.
    key(&mut d, p, Key::Right);
    assert!(d.media_requests.is_empty());
    assert!(window(&d, App::Player).children.iter().filter(|n| n.name.starts_with("10 seconds")).all(|n| n.states & DISABLED != 0));
    d.open_media("/public/song.mp3", p);
    let tick = |pos_ms, dur_ms| MediaTick { frame: None, pos_ms, dur_ms, playing: true, ended: false, presented: 0, dropped: 0, levels: None, error: None, audio_failed: false };
    d.media_info(MediaInfo { audio: "MP3".into(), dur_ms: 100_000, ..Default::default() });
    d.media_tick(tick(40_000, 100_000));
    // Steps add up although the decoder has not come to the first place yet, and end where the song does.
    for _ in 0..2 { key(&mut d, p, Key::Right); }
    key(&mut d, p, Key::Left);
    key(&mut d, p, Key::Home);
    assert_eq!(std::mem::take(&mut d.media_requests), [50_000, 60_000, 50_000, 0].map(MediaCtl::Seek));
    // The same with the two buttons, by pointer and by key.
    let at = |d: &Desktop, name: &str| { let b = window(d, App::Player).children.iter().find(|n| n.name == name).expect(name).bounds; Event::Pointer { x: (b.x + b.w / 2.0) as i32, y: (b.y + b.h / 2.0) as i32 } };
    d.media_tick(tick(0, 100_000));
    d.media_tick(tick(30_000, 100_000));
    d.tick(2_000, p);
    d.media_tick(tick(30_000, 100_000));
    for name in ["10 seconds on", "10 seconds on", "10 seconds back"] { let e = at(&d, name); for e in [e, Event::Button(true), Event::Button(false)] { d.handle(e, p); } }
    assert_eq!(std::mem::take(&mut d.media_requests), [40_000, 50_000, 40_000].map(MediaCtl::Seek));
    tab_to(&mut d, p, "10 seconds back");
    key(&mut d, p, Key::Enter);
    key(&mut d, p, Key::Home);
    assert_eq!(std::mem::take(&mut d.media_requests), [30_000, 0].map(MediaCtl::Seek));
    let shown = |d: &Desktop| window(d, App::Player).children.iter().find(|n| n.name == "Position").expect("a position").value.clone();
    assert_eq!(shown(&d), "0:00 of 1:40");
    // An old place that still comes in is not shown; the new one is, and what follows.
    d.media_tick(tick(40_100, 100_000));
    assert_eq!(shown(&d), "0:00 of 1:40");
    d.media_tick(tick(20, 100_000));
    d.media_tick(tick(7_000, 100_000));
    assert_eq!(shown(&d), "0:07 of 1:40");
    // By pointer: the place shows while the button is down, and playback goes there once, when it is up.
    let b = window(&d, App::Player).children.iter().find(|n| n.name == "Position").unwrap().bounds;
    let at = |part: f32| Event::Pointer { x: (b.x + 8.0 + (b.w - 16.0) * part) as i32, y: (b.y + b.h / 2.0) as i32 };
    for e in [at(0.2), Event::Button(true), at(0.5), at(0.75)] { d.handle(e, p); }
    d.media_tick(tick(8_000, 100_000));
    assert!(d.media_requests.is_empty() && shown(&d).starts_with("1:1"), "{}", shown(&d));
    d.handle(Event::Button(false), p);
    let [MediaCtl::Seek(to)] = std::mem::take(&mut d.media_requests)[..] else { panic!("one place") };
    assert!((74_500..=75_100).contains(&to), "{to}");
    // A film goes on from certain pictures only: after a moment its own place counts.
    d.media_tick(tick(72_000, 100_000));
    assert!(shown(&d).starts_with("1:1"));
    d.tick(5_000, p);
    d.media_tick(tick(73_000, 100_000));
    assert_eq!(shown(&d), "1:13 of 1:40");
    // Past the last moment there is nothing, and hours are written as such.
    d.media_tick(tick(3_599_000, 3_605_000));
    key(&mut d, p, Key::Right);
    assert_eq!(std::mem::take(&mut d.media_requests), [MediaCtl::Seek(3_605_000)]);
    assert_eq!(shown(&d), "1:00:05 of 1:00:05");
    // Closed with the button down: nothing is asked for.
    for e in [at(0.2), Event::Button(true)] { d.handle(e, p); }
    d.close(App::Player);
    d.media_requests.clear();
    d.handle(Event::Button(false), p);
    assert!(d.media_requests.is_empty());
}

#[test]
fn the_outline_is_where_the_keyboard_is() {
    let p = &mut Full::default();
    let mut d = start(p);
    d.ensure_open(App::Settings, p);
    let look = |d: &mut Desktop| { d.render(); d.wins.iter().find(|w| w.app == App::Settings).and_then(|w| w.body()).expect("drawn").px.clone() };
    d.ensure_open(App::Terminal, p);
    let behind = look(&mut d);
    d.ensure_open(App::Settings, p);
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
    assert!(look(&mut d) == behind, "it stays when another window has the keyboard");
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

#[test]
fn settings_region() {
    use aurora_gfx::region as page;
    let p = &mut Full::default();
    let mut d = start(p);
    d.ensure_open(App::Settings, p);
    let r = d.wins.iter().find(|w| w.app == App::Settings).expect("open").r;
    let mut now = 1000;
    let press = |d: &mut Desktop, p: &mut Full, b: aurora_gfx::desktop::Rect| { click(d, p, r.x + b.x + b.w * 0.5, r.y + b.y + b.h * 0.5); d.render(); };
    let typed = |d: &mut Desktop, p: &mut Full, t: &str| for c in t.chars() { key(d, p, Key::Char(c)); };
    let value = |d: &Desktop, name: &str| window(d, App::Settings).children.iter().find(|n| n.name == name && n.role != Role::List).map(|n| n.value.clone()).expect("there");
    press(&mut d, p, aurora_gfx::sysui::settings_tab(r.w, page::PAGE));
    // The rest is on the page.
    let r = aurora_gfx::sysui::settings_page(r);
    let press = |d: &mut Desktop, p: &mut Full, b: aurora_gfx::desktop::Rect| { click(d, p, r.x + b.x + b.w * 0.5, r.y + b.y + b.h * 0.5); d.render(); };
    // The zone in use is where the keyboard is, and it is said what its clocks do.
    assert_eq!((on(&d).name, on(&d).states & SELECTED != 0), ("Europe/Berlin".into(), true));
    assert_eq!(value(&d, "Time zone"), "Europe/Berlin, UTC+1 now, UTC+2 from 28/03/2027");
    assert_eq!(d.settings.region.example(), "25/12/2026  \u{b7}  18:20  \u{b7}  123,456.78");

    // Typing finds a zone, and Enter takes it: asked for once, waited for, and then said.
    typed(&mut d, p, "new y");
    assert_eq!((on(&d).name, on(&d).value), ("Search".into(), "new y".into()));
    key(&mut d, p, Key::Enter);
    assert_eq!(p.asked, ["set timezone America/New_York"]);
    assert!(d.next_wake() <= now);
    d.tick(now, p);
    d.render();
    assert_eq!(value(&d, "Time zone"), "America/New York, UTC-5 now, UTC-4 from 14/03/2027".replace("New York", "New_York"));
    let w = window(&d, App::Settings);
    assert!(w.children.iter().any(|n| n.role == Role::Status && n.name == "The time zone is America/New York now."), "{:#?}", w.lines());
    assert!(d.settings.region.query.is_empty() && d.settings.region.asked.is_none());
    // The same one again is not asked for.
    key(&mut d, p, Key::Enter);
    assert_eq!(p.asked.len(), 1);

    // One that is in no list, by its distance from UTC. Words that fit nothing do nothing.
    typed(&mut d, p, "utc-9:30");
    assert_eq!(d.settings.region.shown, [("UTC-9:30".to_string(), -570)]);
    typed(&mut d, p, "x");
    assert!(d.settings.region.shown.is_empty());
    key(&mut d, p, Key::Enter);
    assert_eq!(p.asked.len(), 1);
    key(&mut d, p, Key::Escape);
    assert!(d.settings.region.shown.len() > 300 && d.focused() == Some(App::Settings));

    // The name: only letters, digits and dashes; Rename can be used once there is another one.
    press(&mut d, p, page::name_rect(r.w));
    assert_eq!((on(&d).name, on(&d).value), ("Computer name".into(), "aurora".into()));
    press(&mut d, p, page::rename_rect(r.w));
    assert_eq!(p.asked.len(), 1);
    press(&mut d, p, page::name_rect(r.w));
    typed(&mut d, p, "- desk_\u{e9}2");
    assert_eq!(on(&d).value, "aurora-desk2");
    typed(&mut d, p, &"x".repeat(40));
    assert_eq!(on(&d).value.len(), page::NAME_MAX);
    key(&mut d, p, Key::Escape);
    assert_eq!(on(&d).value, "aurora");
    for _ in 0..7 { key(&mut d, p, Key::Backspace); }
    key(&mut d, p, Key::Enter);
    assert_eq!(p.asked.len(), 1, "no name at all is none");
    typed(&mut d, p, "den");
    press(&mut d, p, page::rename_rect(r.w));
    assert_eq!(p.asked[1..], ["set hostname den"]);
    // The settings service does not do it: it is said after a while, and what was typed is still there.
    p.config.pop();
    for _ in 0..40 { now += 200; d.tick(now, p); }
    d.render();
    assert_eq!((value(&d, "Computer name").as_str(), d.settings.region.ok, d.settings.region.asked.is_none()), ("den", false, true));
    assert!(d.settings.region.msg.contains("did not take"));

    // The name on the network: off, then on, and what the network makes of it when it says so.
    assert_eq!(value(&d, "Show on the network"), "Nobody on the network is told the name.");
    let switch = |d: &Desktop| window(d, App::Settings).children.iter().find(|n| n.name == "Show on the network").map(|n| (n.states & CHECKED != 0, n.value.clone())).expect("there");
    press(&mut d, p, page::share_rect(r.w));
    assert_eq!(p.asked.last().unwrap(), "set discoverable on");
    for _ in 0..3 { now += 200; d.tick(now, p); }
    d.render();
    assert_eq!(switch(&d), (true, "Others find it once the network is up and the name is free.".into()));
    p.config.push(("found-as".into(), "aurora-2.local".into()));
    now += 500;
    d.tick(now, p);
    d.render();
    assert_eq!(switch(&d), (true, "Others find it as aurora-2.local.".into()));
    press(&mut d, p, page::share_rect(r.w));
    assert_eq!(p.asked.last().unwrap(), "set discoverable off");
    // Nobody looks for ever.
    for _ in 0..100 { now += 200; d.tick(now, p); }
    assert!(d.settings.region.net.is_none() && !switch(&d).0);

    // The clock: its own, then the network's, with what becomes of it.
    let clock = |d: &Desktop| window(d, App::Settings).children.iter().find(|n| n.name == "Set the clock by the network").map(|n| (n.states & CHECKED != 0, n.value.clone())).expect("there");
    assert_eq!(clock(&d), (false, "The computer's own clock is not checked.".into()));
    press(&mut d, p, page::clock_rect(r.w));
    assert_eq!(p.asked.last().unwrap(), "set network-time on");
    for _ in 0..3 { now += 200; d.tick(now, p); }
    d.render();
    assert_eq!(clock(&d), (true, "time.example is asked for the time.".into()));
    for (key, value, said) in [("clock-trouble", "it does not answer", "time.example: it does not answer."), ("clock-trouble", "", "time.example is asked for the time."), ("clock-set", "by time.example, 0 s ago", "Set by time.example, 0 s ago.")] {
        p.config.push((key.into(), value.into()));
        now += 500;
        d.tick(now, p);
        d.render();
        assert_eq!(clock(&d), (true, said.into()));
    }
    press(&mut d, p, page::clock_rect(r.w));
    assert_eq!(p.asked.last().unwrap(), "set network-time off");
    for _ in 0..100 { now += 200; d.tick(now, p); }
    assert!(d.settings.region.net.is_none() && !clock(&d).0);

    // The date and the time by hand: typed, by the arrow keys, by a click on a part, and set by Enter and by the button.
    assert_eq!(value(&d, "Date and time"), "2026-12-25 12:20");
    press(&mut d, p, page::when_rect(r.w));
    typed(&mut d, p, "x");
    press(&mut d, p, page::part_rect(r.w, 0));
    typed(&mut d, p, "2027-3-9 7");
    assert_eq!((on(&d).name, on(&d).value), ("Date and time".into(), "2027-03-09 07:20".into()));
    key(&mut d, p, Key::Right);
    key(&mut d, p, Key::Up);
    let before = p.asked.len();
    key(&mut d, p, Key::Enter);
    assert_eq!(p.asked[before..], ["set clock 2027-03-09 07:21"]);
    d.render();
    let w = window(&d, App::Settings);
    assert!(w.children.iter().any(|n| n.role == Role::Status && n.name == "The clock is set to 2027-03-09 07:21."), "{:#?}", w.lines());
    // Nothing was chosen since, so there is nothing to set; Escape gives up what was.
    press(&mut d, p, page::set_rect(r.w));
    press(&mut d, p, page::part_rect(r.w, 3));
    key(&mut d, p, Key::Down);
    key(&mut d, p, Key::Escape);
    assert!(d.settings.region.when.is_none());
    press(&mut d, p, page::set_rect(r.w));
    assert_eq!(p.asked.len(), before + 1);
    press(&mut d, p, page::part_rect(r.w, 3));
    typed(&mut d, p, "9");
    press(&mut d, p, page::set_rect(r.w));
    assert_eq!(p.asked[before + 1..], ["set clock 2026-12-25 09:20"]);
    // It goes on while the page is there.
    now += 60_000;
    d.tick(now, p);
    d.render();
    assert_eq!(value(&d, "Date and time"), "2026-12-25 12:21");
    // While the network sets the clock nobody else does.
    press(&mut d, p, page::clock_rect(r.w));
    for _ in 0..3 { now += 200; d.tick(now, p); }
    d.render();
    let before = p.asked.len();
    press(&mut d, p, page::part_rect(r.w, 0));
    typed(&mut d, p, "2030");
    press(&mut d, p, page::set_rect(r.w));
    assert!(d.settings.region.when.is_none() && p.asked.len() == before);
    d.settings.region.query.clear();
    d.settings.region.find();
    press(&mut d, p, page::clock_rect(r.w));
    for _ in 0..3 { now += 200; d.tick(now, p); }
    d.render();

    // A zone by a click, and the wheel.
    let first = d.settings.region.shown[d.settings.region.top + 2].0.clone();
    press(&mut d, p, page::row_rect(r.w, 2));
    assert_eq!(p.asked.last().unwrap(), &format!("set timezone {first}"));
    let top = d.settings.region.top;
    d.handle(Event::Wheel(2), p);
    assert!(d.settings.region.top > top);
}
