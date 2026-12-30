//! Windows placed, moved and sized with the keyboard.
mod common;
use aurora_gfx::compositor::Side;
use aurora_gfx::desktop::{App, Desktop, Event, Key, Out, Rect, Way};
use common::{desktop, System};

const SIZE: u8 = 10;

fn key(d: &mut Desktop, k: Key) { d.handle(Event::Key(k), &mut System); d.render(); }
fn win(d: &Desktop, a: App) -> Rect { d.wins.iter().find(|w| w.app == a).unwrap().r }
fn at(r: Rect) -> (i32, i32, i32, i32) { (r.x as i32, r.y as i32, r.w as i32, r.h as i32) }
fn front(d: &mut Desktop, a: App) -> Rect { d.ensure_open(a, &mut System); d.render(); d.trace.clear(); win(d, a) }
fn said(d: &mut Desktop) -> Vec<String> { std::mem::take(&mut d.trace).into_iter().filter_map(|t| t.strip_prefix("reader: ").map(String::from)).collect() }

#[test]
fn halves_quarters_and_back() {
    let mut d = desktop();
    let was = front(&mut d, App::Files);
    let mut seen = Vec::new();
    for _ in 0..4 { key(&mut d, Key::Place(Way::Left)); seen.push(at(win(&d, App::Files))); }
    // 1280 x 800, 8 pixels between windows and around them, the bar above and the shelf below.
    assert_eq!(seen, [(8, 40, 628, 672), (8, 40, 628, 332), (8, 380, 628, 332), (8, 40, 628, 672)]);
    key(&mut d, Key::Place(Way::Right));
    assert_eq!(at(win(&d, App::Files)), (644, 40, 628, 672));
    // All of it from a half, and from there back to where it was first.
    key(&mut d, Key::MaximizeWindow);
    assert_eq!(at(win(&d, App::Files)), (8, 40, 1264, 672));
    key(&mut d, Key::Place(Way::Down));
    assert_eq!(at(win(&d, App::Files)), at(was));
    // One that was not placed goes away; the next one has the keyboard.
    key(&mut d, Key::Place(Way::Down));
    assert!(d.wins.iter().any(|w| w.app == App::Files && w.min));
    assert_ne!(d.focused(), Some(App::Files));
}

#[test]
fn a_window_of_one_size_stands_in_the_middle() {
    let mut d = desktop();
    d.surface_new(7, 300, 200, "Clock").expect("a window");
    d.render();
    let app = d.focused().unwrap();
    key(&mut d, Key::Place(Way::Right));
    let r = win(&d, app);
    assert_eq!((r.w, r.x), (300.0, 644.0 + (628.0 - 300.0) / 2.0));
    key(&mut d, Key::SizeWindow);
    key(&mut d, Key::Right);
    assert_eq!(at(win(&d, app)), at(r), "it has one size");
    // One that is wider than a half stays on the display whole, on its side.
    d.surface_new(8, 900, 200, "Wide").expect("a window");
    let app = d.focused().unwrap();
    key(&mut d, Key::Place(Way::Right));
    assert_eq!(win(&d, app).x, 1272.0 - 900.0);
    key(&mut d, Key::Place(Way::Left));
    assert_eq!(win(&d, app).x, 8.0);
}

#[test]
fn whole_pixels_everywhere() {
    for (v, want) in [(3.0, 3.0), (3.4, 3.0), (3.5, 4.0), (0.0, 0.0), (-3.0, -3.0), (-3.4, -3.0), (-3.6, -4.0), (-520.0, -520.0)] {
        assert_eq!(Rect::new(v, v, 10.0, 10.0).snap().x, want, "{v}");
    }
}

#[test]
fn displays() {
    let mut d = desktop();
    let was = front(&mut d, App::Files);
    key(&mut d, Key::Display(Way::Right));
    assert_eq!(at(win(&d, App::Files)), at(was), "there is no other");
    d.set_outputs(&[Out { w: 1024, h: 768, side: Side::Right, of: 0, id: 2, along: 0 }, Out { w: 800, h: 600, side: Side::Above, of: 0, id: 3, along: 0 }]).expect("fits");
    key(&mut d, Key::Place(Way::Left));
    key(&mut d, Key::Display(Way::Right));
    assert_eq!(at(win(&d, App::Files)), (1288, 8, 500, 752), "the left half of the other");
    // All of the display it is on, not of the first one.
    key(&mut d, Key::MaximizeWindow);
    assert_eq!(at(win(&d, App::Files)), (1288, 8, 1008, 752));
    key(&mut d, Key::MaximizeWindow);
    let r = win(&d, App::Files);
    assert!((r.w, r.h) == (was.w, was.h) && r.x >= 1288.0 && r.x + r.w <= 1280.0 + 1016.0, "put back, it is still on this display: {:?}", at(r));
    key(&mut d, Key::Display(Way::Right));
    assert_eq!(at(win(&d, App::Files)), at(r));
    key(&mut d, Key::Display(Way::Left));
    let r = win(&d, App::Files);
    assert!(r.x >= 8.0 && r.x + r.w <= 1272.0 && r.y >= 40.0 && r.y + r.h <= 712.0, "{:?}", at(r));
    key(&mut d, Key::Display(Way::Up));
    assert!(win(&d, App::Files).y < 0.0);
    key(&mut d, Key::Display(Way::Down));
    assert!(win(&d, App::Files).y >= 40.0);
}

/// The outline of the window that has the keyboard is where the window is, on whichever display.
#[test]
fn the_outline_stays_with_its_window() {
    for rtl in [false, true] {
        let mut d = desktop();
        while let Some(app) = d.wins.last().map(|w| w.app) { d.close(app); }
        d.locale.rtl = rtl;
        d.set_theme(false);
        d.set_verify(true);
        d.set_outputs(&[Out { w: 800, h: 600, side: Side::Above, of: 0, id: 3, along: 0 }]).expect("fits");
        front(&mut d, App::Files);
        // The other display's pixels are right of the first one's.
        let other = |d: &Desktop| -> Vec<u32> { (0..600).flat_map(|y| (1280..2080).map(move |x| (x, y))).map(|(x, y)| d.back().px[y * d.back().pw + x] & 0x00FF_FFFF).collect() };
        let empty = other(&d);
        // Partly beyond the right edge, where no display is.
        d.wins.last_mut().unwrap().r.x = 900.0;
        d.set_theme(false);
        key(&mut d, Key::CycleWindow(false));
        // (The pictures of the windows go.)
        d.tick(60_000, &mut System);
        d.render();
        let line = |d: &Desktop, x: usize, y: usize| { let c = d.back().px[y * d.back().pw + x]; (0..3).all(|k| c >> (8 * k) & 255 > 240) };
        let r = win(&d, App::Files);
        assert!((r.y as usize + 100..r.y as usize + 200).all(|y| line(&d, r.x as usize + 1, y)), "it has the outline");
        assert!(other(&d) == empty, "nothing of it is on the other display");
        // Over there it goes with it.
        key(&mut d, Key::Display(Way::Up));
        let r = win(&d, App::Files);
        let (x, y) = (r.x as usize + 1280, (r.y + 600.0) as usize);
        assert!(r.y < 0.0 && (y + 100..y + 200).all(|y| line(&d, x + 1, y)), "{:?}", at(r));
        let bad: Vec<&String> = d.trace.iter().filter(|t| t.contains("changed outside") || t.contains("differ from a full composition")).collect();
        assert!(bad.is_empty(), "{bad:?}");
    }
}

#[test]
fn moved_and_sized_step_by_step() {
    let mut d = desktop();
    let r = front(&mut d, App::Files);
    let (x, y, w, h) = at(r);
    key(&mut d, Key::MoveWindow);
    key(&mut d, Key::Right);
    key(&mut d, Key::Up);
    key(&mut d, Key::Shift(Way::Left));
    assert_eq!(at(win(&d, App::Files)), (x + 15, y - 16, w, h));
    // The window gets no letters meanwhile.
    let sel = d.files.sel;
    key(&mut d, Key::Tab);
    key(&mut d, Key::Char('q'));
    assert_eq!(d.files.sel, sel);
    key(&mut d, Key::Escape);
    assert_eq!(at(win(&d, App::Files)), at(r));
    // As far as it goes: some of its title bar stays in reach.
    key(&mut d, Key::MoveWindow);
    for _ in 0..200 { key(&mut d, Key::Left); key(&mut d, Key::Up); }
    let m = win(&d, App::Files);
    assert_eq!((m.x + m.w, m.y), (80.0, 36.0));
    key(&mut d, Key::Enter);
    assert_eq!(at(win(&d, App::Files)), at(m));
    key(&mut d, Key::Left);
    assert_eq!(at(win(&d, App::Files)), at(m), "Enter ended it");
    key(&mut d, Key::Place(Way::Left));
    key(&mut d, Key::SizeWindow);
    for _ in 0..3 { key(&mut d, Key::Right); }
    key(&mut d, Key::Down);
    assert_eq!(at(win(&d, App::Files)), (8, 40, 628 + 48, 672 + 16));
    // Another window's turn ends it; the window stays as it is.
    key(&mut d, Key::CycleWindow(false));
    key(&mut d, Key::Right);
    assert_eq!(at(win(&d, App::Files)), (8, 40, 676, 688));
    // Back from sizing is back to the half it filled, from which it still goes back.
    d.ensure_open(App::Files, &mut System);
    key(&mut d, Key::Place(Way::Right));
    key(&mut d, Key::SizeWindow);
    key(&mut d, Key::Left);
    key(&mut d, Key::Escape);
    assert_eq!(at(win(&d, App::Files)), (644, 40, 628, 672));
    key(&mut d, Key::Place(Way::Down));
    assert_eq!(at(win(&d, App::Files)), (8, 40, 676, 688));
}

#[test]
fn a_program_is_asked_for_each_size() {
    let mut d = desktop();
    d.surface_new(7, 300, 200, "Letter").expect("a window");
    assert_eq!(d.surface_limits(7, (200, 100), (1000, 500)), "ok");
    let asked = |d: &mut Desktop| std::mem::take(&mut d.surface_events).into_iter().filter(|e| e.1 == SIZE).map(|e| (e.2 & 0xFFFF, e.2 >> 16)).collect::<Vec<_>>();
    asked(&mut d);
    key(&mut d, Key::SizeWindow);
    key(&mut d, Key::Right);
    key(&mut d, Key::Right);
    assert_eq!(asked(&mut d), [(316, 200)]);
    assert!(d.surface_resize(7, 316, 200).is_some());
    assert_eq!(asked(&mut d), [(332, 200)]);
    assert!(d.surface_resize(7, 332, 200).is_some());
    key(&mut d, Key::Escape);
    assert_eq!(asked(&mut d), [(300, 200)]);
}

#[test]
fn the_reader_says_where_it_goes() {
    let mut d = desktop();
    front(&mut d, App::Files);
    d.access.reader = true;
    key(&mut d, Key::Place(Way::Left));
    said(&mut d);
    key(&mut d, Key::MoveWindow);
    assert_eq!(said(&mut d), ["Move the window with the arrow keys. Enter keeps it, Escape puts it back.", "8, 40"]);
    key(&mut d, Key::Right);
    assert_eq!(said(&mut d), ["24, 40"]);
    key(&mut d, Key::Left);
    assert_eq!(said(&mut d), ["8, 40"]);
    key(&mut d, Key::Enter);
    key(&mut d, Key::SizeWindow);
    assert_eq!(said(&mut d), ["Size the window with the arrow keys. Enter keeps it, Escape puts it back.", "628 \u{d7} 672"]);
}

#[test]
fn the_menu_does_it_too() {
    let mut d = desktop();
    front(&mut d, App::Files);
    let pick = |d: &mut Desktop, typed: &str| { key(d, Key::FocusMenus); for _ in 0..4 { key(d, Key::Right); } for c in typed.chars() { key(d, Key::Char(c)); } key(d, Key::Enter); };
    pick(&mut d, "l");
    assert_eq!(at(win(&d, App::Files)), (8, 40, 628, 672));
    pick(&mut d, "mm");
    key(&mut d, Key::Right);
    key(&mut d, Key::Enter);
    assert_eq!(at(win(&d, App::Files)), (24, 40, 628, 672), "{:?}", d.trace);
}

/// On a small screen, and when everything is drawn larger, windows are on it with all of themselves, so that their buttons can be pressed.
#[test]
fn whole_on_a_small_screen() {
    use aurora_gfx::scale::Scale;
    let all = [App::Terminal, App::Files, App::Settings, App::Notes, App::Software, App::Player, App::TaskManager];
    let inside = |r: Rect, w: f32, h: f32| r.x >= 0.0 && r.y >= 32.0 && r.x + r.w <= w && r.y + r.h <= h;
    for (w, h) in [(1024, 768), (1024, 600), (800, 600), (1280, 800), (1920, 1080)] {
        let mut d = Desktop::new(w, h, common::fonts(), &mut System, Vec::new(), "08:30".into());
        for a in all {
            let r = front(&mut d, a);
            assert!(inside(r, w as f32, h as f32), "{a:?} on {w}x{h}: {r:?}");
        }
        // As much as there is room for, and where it always was if it has room there.
        let f = win(&d, App::Files);
        assert_eq!((f.x, f.w), ((w as f32 - 778.0).min(470.0), 770.0));
    }
    // Everything larger: 1920x1080 pixels are 1280x720 points at 150 %.
    let mut d = Desktop::on_screen_of(1920, 1080, Some(Scale::ONE), common::fonts(), &mut System, Vec::new(), "08:30".into());
    for a in all { front(&mut d, a); }
    d.surface_new(7, 400, 300, "Clock").expect("a window");
    // One that the person moved past the edge stays there.
    let far = d.wins.iter().position(|w| w.app == App::Notes).unwrap();
    d.wins[far].r.x = -200.0;
    let was = win(&d, App::Files);
    d.set_scale(Some(150));
    d.render();
    let (w, h) = (1280.0, 720.0);
    for win in &d.wins {
        if win.app != App::Notes { assert!(inside(win.r, w, h), "{:?}: {:?}", win.app, win.r); }
    }
    assert_eq!(win(&d, App::Notes).x, -200.0);
    let f = win(&d, App::Files);
    assert!(f.x == was.x && f.y < was.y && (f.w, f.h) == (was.w, was.h), "no further than it needs: {f:?}");
}
