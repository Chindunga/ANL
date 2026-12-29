//! What the magnifier shows: around the pointer while that is used, where the keyboard is while keys are pressed. The
//! factor is kept for the person who chose it.
use aurora_gfx::a11y::{encode, Node, Role, FOCUSED};
use aurora_gfx::desktop::Rect;
use aurora_gfx::provider::{Effect, Found, Item, Provider, Run};
use aurora_gfx::theme::TITLE_H;
use aurora_gfx::{App, Desktop, Event, Key};
mod common;
use common::desktop;

/// A shell that keeps `a11y` choices as the real one does.
/// `later`: it is a program of its own, and carries a line out after `run` returned.
struct Shell { name: &'static str, prefs: String, ran: Vec<String>, later: Option<Vec<Effect>> }
fn shell(name: &'static str, prefs: &str) -> Shell { Shell { name, prefs: prefs.into(), ran: Vec::new(), later: None } }
impl Provider for Shell {
    fn user_name(&self) -> String { self.name.into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { format!("/home/{}", self.name) }
    fn prompt(&self) -> String { "$ ".into() }
    fn list(&mut self, _: &str) -> Result<Vec<Item>, String> { Ok(Vec::new()) }
    fn read_text(&mut self, p: &str) -> Result<String, String> { if p.ends_with("/.aura-prefs") { Ok(self.prefs.clone()) } else { Err("no".into()) } }
    fn is_dir(&mut self, _: &str) -> Option<bool> { None }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, line: &str) -> Run {
        self.ran.push(line.into());
        let mut r = Run::default();
        if let ["a11y", k, v] = line.split(' ').collect::<Vec<_>>()[..] { r.effects.push(Effect::Access(k.into(), v.into())); }
        if let Some(l) = &mut self.later { l.append(&mut r.effects); }
        r
    }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
}

/// The part of the screen that shows after the next frame.
fn shown(d: &mut Desktop) -> Rect {
    d.render();
    let ((x, y), z) = (d.view(), d.zoom as f32);
    Rect::new(x as f32, y as f32, 1280.0 / z, 800.0 / z)
}
fn holds(v: Rect, r: Rect) -> bool { r.x >= v.x && r.y >= v.y && r.x + r.w <= v.x + v.w && r.y + r.h <= v.y + v.h }

#[test]
fn it_shows_the_pointer_or_the_keyboard() {
    let p = &mut shell("alice", "");
    let mut d = desktop();
    d.surface_new(7, 600, 500, "Letter").expect("a window");
    let win = d.wins.last().unwrap().r;
    // A field at the top and one at the bottom; the second has a caret in it.
    let (top, low, caret) = (Rect::new(10.0, 10.0, 200.0, 28.0), Rect::new(10.0, 460.0, 580.0, 28.0), Rect::new(550.0, 460.0, 2.0, 28.0));
    let form = |a: u8, b: u8| encode(&[Node::new(Role::TextField, "Name", top).states(a), Node::new(Role::TextField, "Town", low).states(b).child(Node::caret(caret))]);
    let on = |r: Rect| Rect::new(win.x + r.x, win.y + TITLE_H + r.y, r.w, r.h);
    // With the pointer: the point under it is shown where it is.
    d.handle(Event::Pointer { x: 1000, y: 700 }, p);
    d.handle(Event::Key(Key::Zoom(1)), p);
    assert_eq!((shown(&mut d).x, shown(&mut d).y), (500.0, 350.0));
    assert!(d.status().contains(" zoom=2 view=500,350"));
    // A key: to the field that has the keyboard, and only as far as it takes.
    d.surface_access(7, &form(FOCUSED, 0));
    assert_eq!(shown(&mut d).x, 500.0, "what a program says does not move it while the pointer is used");
    d.handle(Event::Key(Key::Tab), p);
    let v = shown(&mut d);
    assert!(holds(v, on(top)), "{v:?} {:?}", on(top));
    let again = shown(&mut d);
    assert_eq!((again.x, again.y), (v.x, v.y), "it stays");
    // The next field, twice as wide as the view at 4 times: its caret counts.
    d.handle(Event::Key(Key::Zoom(1)), p);
    d.handle(Event::Key(Key::Zoom(1)), p);
    d.surface_access(7, &form(0, FOCUSED));
    let v = shown(&mut d);
    assert!(holds(v, on(caret)), "{v:?} {:?}", on(caret));
    // The pointer again.
    d.handle(Event::Pointer { x: 0, y: 0 }, p);
    let v = shown(&mut d);
    assert_eq!((v.x, v.y), (0.0, 0.0));
    // Everything the keyboard can be in shows: Find, the shelf, the menus, Settings, the Terminal's command line.
    d.handle(Event::Key(Key::ToggleFind), p);
    assert!(shown(&mut d).x > 0.0);
    d.handle(Event::Key(Key::Escape), p);
    d.handle(Event::Key(Key::FocusShelf), p);
    let v = shown(&mut d);
    let on_shelf = d.a11y_tree().focused().expect("an icon").bounds;
    assert!(holds(v, on_shelf), "{v:?} {on_shelf:?}");
    d.handle(Event::Key(Key::Escape), p);
    d.handle(Event::Key(Key::FocusMenus), p);
    let v = shown(&mut d);
    let line = d.a11y_tree().focused().expect("a menu").bounds;
    assert!(v.y < 20.0 && holds(v, line), "{v:?} {line:?}");
    d.handle(Event::Key(Key::Escape), p);
    d.ensure_open(App::Settings, p);
    for i in 0..40 {
        d.handle(Event::Key(if i % 5 == 0 { Key::SwitchTab(false) } else { Key::Tab }), p);
        let v = shown(&mut d);
        let n = d.a11y_tree().focused().map(|n| (n.name.clone(), n.bounds)).expect("a control");
        assert!(holds(v, Rect::new(n.1.x, n.1.y, n.1.w.min(v.w), n.1.h.min(v.h))), "{n:?} in {v:?}");
        d.handle(Event::Key(Key::Down), p);
    }
}

#[test]
fn the_terminals_caret_shows() {
    let p = &mut shell("alice", "");
    let mut d = desktop();
    d.ensure_open(App::Terminal, p);
    let win = d.wins.last().unwrap().r;
    for _ in 0..3 { d.handle(Event::Key(Key::Zoom(1)), p); }
    d.handle(Event::Key(Key::Char('a')), p);
    let first = shown(&mut d);
    assert!(first.x < win.x + 20.0, "{first:?} {win:?}");
    // Typing goes to the right in steps no larger than a character, down again at the end of a row.
    let (mut last, mut far) = (first, 0.0f32);
    for _ in 0..90 {
        d.handle(Event::Key(Key::Char('a')), p);
        let v = shown(&mut d);
        assert!(v.x - last.x < 12.0, "{last:?} {v:?}");
        (last, far) = (v, far.max(v.x));
    }
    assert!(far > first.x + 100.0 && last.x < far, "{far} {last:?}");
    // What comes out moves the command line down, and the view with it.
    d.print(&(0..60).map(|n| format!("line {n}")).collect::<Vec<_>>());
    let v = shown(&mut d);
    assert!(v.y + v.h > win.y + win.h - 40.0, "{v:?} {win:?}");
}

#[test]
fn the_factor_is_kept_for_the_person() {
    let mut d = desktop();
    let p = &mut shell("alice", "");
    d.handle(Event::Key(Key::Zoom(1)), p);
    assert_eq!(p.ran, ["a11y zoom 2"]);
    // At the end of the range nothing changes, and nothing is written.
    for _ in 0..5 { d.handle(Event::Key(Key::Zoom(1)), p); }
    assert_eq!((d.zoom, p.ran.len()), (4, 3));
    // Behind the sign-in screen it enlarges, and is kept once the person is in.
    d.lock("test", p);
    p.ran.clear();
    d.handle(Event::Key(Key::Zoom(-1)), p);
    assert_eq!((d.zoom, p.ran.len()), (3, 0));
    p.prefs = "zoom 4\n".into();
    d.resume(p, 1, false);
    assert_eq!(d.zoom, 3);
    d.handle(Event::Key(Key::Tab), p);
    assert_eq!(p.ran, ["a11y zoom 3"]);
    // Everyone else has their own, and without one it is off.
    let bob = &mut shell("bob", "text 100\nzoom 2\n");
    d.resume(bob, 1, false);
    assert_eq!(d.zoom, 2);
    let eve = &mut shell("eve", "zoom 9\n");
    d.resume(eve, 1, false);
    assert_eq!(d.zoom, 1);
    // A desktop made for the next person takes over what was chosen on the sign-in screen, and nothing else.
    for (chosen, zoom) in [(true, 3), (false, 1)] {
        let mut d = desktop();
        d.carry((5, 6), 3, (chosen, false));
        d.resume(&mut shell("eve", ""), 1, true);
        assert_eq!((d.zoom, d.cursor), (zoom, (5, 6)));
    }
}

/// Magnifying with a key says nothing in the Terminal, where somebody works; the command does.
#[test]
fn a_key_leaves_the_terminal_alone() {
    for later in [false, true] {
        let p = &mut shell("alice", "");
        p.later = later.then(Vec::new);
        let mut d = desktop();
        d.ensure_open(App::Terminal, p);
        let mut act = |d: &mut Desktop, k: Key| {
            d.handle(Event::Key(k), p);
            let fx = p.later.as_mut().map(std::mem::take).unwrap_or_default();
            d.shell_effects(fx, p);
        };
        let before = d.term.lines.clone();
        for k in [Key::Zoom(1), Key::Zoom(1), Key::Zoom(-1), Key::Zoom(0)] { act(&mut d, k); }
        assert_eq!((d.zoom, &d.term.lines), (1, &before), "later: {later}");
        d.term.set_input("a11y zoom 2".into());
        act(&mut d, Key::Enter);
        assert_eq!(d.zoom, 2);
        assert!(d.term.lines.last().unwrap().contains("magnifier 2x"), "later: {later}: {:?}", d.term.lines);
    }
}

/// Smooth edges unless the person says otherwise, in the menu or in the Terminal; the choice is theirs.
#[test]
fn its_edges_are_smooth_until_somebody_says_otherwise() {
    let p = &mut shell("alice", "");
    let mut d = desktop();
    assert!(d.access.smooth);
    let choose = |d: &mut Desktop, p: &mut Shell| {
        // (The bar has its menus once it is drawn.)
        d.render();
        d.handle(Event::Key(Key::FocusMenus), p);
        // Through every menu, twice around at most.
        for step in 0..200 {
            if d.a11y_tree().focused().is_some_and(|n| n.name == "Smooth Edges When Enlarged") { d.handle(Event::Key(Key::Enter), p); return; }
            d.handle(Event::Key(if step % 20 == 19 { Key::Right } else { Key::Down }), p);
        }
        panic!("it is in no menu");
    };
    choose(&mut d, p);
    assert_eq!((p.ran.last().unwrap().as_str(), d.access.smooth), ("a11y smooth off", false));
    choose(&mut d, p);
    assert_eq!((p.ran.last().unwrap().as_str(), d.access.smooth), ("a11y smooth on", true));
    // Kept, and not for the next person.
    d.resume(&mut shell("bob", "zoom 2\nsmooth off\n"), 1, true);
    assert_eq!((d.zoom, d.access.smooth), (2, false));
    d.resume(&mut shell("eve", "zoom 2\nsmooth maybe\n"), 1, true);
    assert_eq!((d.zoom, d.access.smooth), (2, true));
}
