//! Windows of programs that the person makes larger and smaller (ABI 1.31): the program is asked, one size at a time, and
//! gets its window back when it does not answer.
use aurora_gfx::{App, Desktop, Event, Key};
mod common;
use common::{desktop, System};

const SIZE: u8 = 10;
const EDGE: f32 = 3.0;

fn point(d: &mut Desktop, x: f32, y: f32) {
    d.handle(Event::Pointer { x: x as i32, y: y as i32 }, &mut System);
}
/// The size of the window's content.
fn inside(d: &Desktop) -> (i32, i32) {
    let w = d.wins.iter().find(|w| w.app == App::Client(0)).unwrap();
    (w.r.w as i32, (w.r.h - aurora_gfx::theme::TITLE_H) as i32)
}
fn asked(d: &mut Desktop) -> Vec<(i32, i32)> {
    std::mem::take(&mut d.surface_events).into_iter().filter(|e| e.1 == SIZE).map(|e| (e.2 & 0xFFFF, e.2 >> 16)).collect()
}
fn corner(d: &Desktop) -> (f32, f32) { let r = d.wins.last().unwrap().r; (r.x + r.w - EDGE, r.y + r.h - EDGE) }

#[test]
fn a_programs_window_takes_other_sizes() {
    let p = &mut System;
    let mut d = desktop();
    d.surface_new(7, 300, 200, "Letter").expect("a window");
    d.tick(1_000, p);
    // Until the program says what it can be, its size is fixed.
    let (x, y) = corner(&d);
    let drag = |d: &mut Desktop, dx: f32, dy: f32| { let (x, y) = corner(d); point(d, x, y); d.handle(Event::Button(true), &mut System); point(d, x + dx, y + dy); };
    let drop = |d: &mut Desktop| { d.handle(Event::Button(false), &mut System); };
    drag(&mut d, 80.0, 40.0);
    drop(&mut d);
    d.handle(Event::Key(Key::MaximizeWindow), p);
    assert_eq!((inside(&d), corner(&d), asked(&mut d)), ((300, 200), (x, y), vec![]));
    for (min, max) in [((0, 10), (20, 20)), ((30, 30), (20, 40)), ((10, 10), (1025, 100))] { assert!(d.surface_limits(7, min, max).starts_with("err 22 "), "{min:?} {max:?}"); }
    assert!(d.surface_limits(8, (1, 1), (2, 2)).starts_with("err 2 "));
    assert_eq!(d.surface_limits(7, (200, 100), (1000, 500)), "ok");
    // The window follows the pointer; the program is asked once, and again when it has answered.
    drag(&mut d, 80.0, 40.0);
    point(&mut d, x + 100.0, y + 50.0);
    assert_eq!((inside(&d), asked(&mut d)), ((400, 250), vec![(380, 240)]));
    assert!(d.surface_resize(7, 380, 240).is_some());
    assert_eq!((inside(&d), asked(&mut d)), ((400, 250), vec![(400, 250)]));
    drop(&mut d);
    assert!(d.surface_resize(7, 400, 250).is_some());
    assert_eq!((inside(&d), asked(&mut d)), ((400, 250), vec![]));
    // Not smaller or larger than it says.
    drag(&mut d, -390.0, -240.0);
    assert_eq!((inside(&d), asked(&mut d)), ((200, 100), vec![(200, 100)]));
    d.surface_resize(7, 200, 100);
    drop(&mut d);
    // Filling the desktop is as far as it goes, in the middle; and back.
    d.handle(Event::Key(Key::MaximizeWindow), p);
    let r = d.wins.last().unwrap().r;
    assert_eq!((inside(&d), asked(&mut d), r.x), ((1000, 500), vec![(1000, 500)], 140.0));
    d.surface_resize(7, 1000, 500);
    d.handle(Event::Key(Key::MaximizeWindow), p);
    assert_eq!((inside(&d), asked(&mut d)), ((200, 100), vec![(200, 100)]));
    // The program does nothing: after a second its window is as large as what it shows.
    assert_eq!(d.next_wake(), 2_000);
    d.tick(1_990, p);
    assert_eq!(inside(&d), (200, 100));
    d.tick(2_000, p);
    assert_eq!((inside(&d), asked(&mut d)), ((1000, 500), vec![]));
    // A size of the program's own takes the window along, as before.
    d.surface_resize(7, 320, 240);
    assert_eq!((inside(&d), asked(&mut d)), ((320, 240), vec![]));
    // What was there stays until the next picture.
    d.render();
}

#[test]
fn a_slow_programs_late_answers_do_not_move_its_window() {
    let p = &mut System;
    let mut d = desktop();
    d.surface_new(7, 300, 200, "Letter").expect("a window");
    d.surface_limits(7, (200, 100), (1000, 500));
    d.tick(1_000, p);
    let (x, y) = corner(&d);
    point(&mut d, x, y);
    d.handle(Event::Button(true), p);
    point(&mut d, x + 20.0, y);
    assert_eq!(asked(&mut d), [(320, 200)]);
    // A second later the pointer is somewhere else, and there is no answer yet: it is asked again, and once more.
    point(&mut d, x + 60.0, y);
    d.tick(2_000, p);
    assert_eq!(asked(&mut d), [(360, 200)]);
    point(&mut d, x + 80.0, y);
    d.tick(3_000, p);
    assert_eq!(asked(&mut d), [(380, 200)]);
    d.handle(Event::Button(false), p);
    // Now it gets to them, one after the other: the window stays where the person left it.
    for (w, at) in [(320, 3_900), (360, 4_800), (380, 5_700)] {
        d.tick(at, p);
        assert!(d.surface_resize(7, w, 200).is_some());
        assert_eq!((inside(&d), asked(&mut d)), ((380, 200), vec![]), "{w}");
    }
    d.tick(9_000, p);
    // One of its own later on takes the window along again.
    d.surface_resize(7, 320, 200);
    assert_eq!(inside(&d), (320, 200));
}

#[test]
fn an_answer_after_the_window_gave_up_still_puts_it_there() {
    let p = &mut System;
    let mut d = desktop();
    d.surface_new(7, 300, 200, "Letter").expect("a window");
    d.surface_limits(7, (200, 100), (1000, 500));
    d.tick(1_000, p);
    let was = d.wins.last().unwrap().r;
    // It fills the desktop; its program is busy for longer than the window waits.
    d.handle(Event::Key(Key::MaximizeWindow), p);
    let there = d.wins.last().unwrap().r;
    assert_eq!(asked(&mut d), [(1000, 500)]);
    d.tick(2_000, p);
    assert_eq!(inside(&d), (300, 200));
    d.surface_resize(7, 1000, 500);
    assert_eq!((d.wins.last().unwrap().r, asked(&mut d)), (there, vec![]));
    // So it can go back to where it was.
    d.handle(Event::Key(Key::MaximizeWindow), p);
    assert_eq!((d.wins.last().unwrap().r, asked(&mut d)), (was, vec![(300, 200)]));
    d.surface_resize(7, 300, 200);
    // Moved meanwhile, it stays where the person put it, and is as large as its program made it.
    d.handle(Event::Key(Key::MaximizeWindow), p);
    d.tick(3_000, p);
    let r = d.wins.last().unwrap().r;
    point(&mut d, r.x + 120.0, r.y + 12.0);
    d.handle(Event::Button(true), p);
    point(&mut d, r.x + 90.0, r.y + 42.0);
    d.handle(Event::Button(false), p);
    let r = d.wins.last().unwrap().r;
    d.surface_resize(7, 1000, 500);
    let now = d.wins.last().unwrap().r;
    assert_eq!(((now.x, now.y), inside(&d)), ((r.x, r.y), (1000, 500)));
    assert!(d.wins.last().unwrap().placed.is_none());
}

#[test]
fn a_programs_window_takes_other_titles() {
    let mut d = desktop();
    d.surface_new(7, 300, 200, "Letter").expect("a window");
    assert_eq!(d.surface_title(7, "to\tada.txt").0, "ok");
    assert!(d.a11y_tree().lines().concat().contains("toada.txt"));
    assert_eq!(d.surface_title(7, " ").0, "ok");
    assert!(d.a11y_tree().lines().concat().contains("Untitled"));
    assert!(d.surface_title(8, "x").0.starts_with("err 2 "));
    // The bar shows it, and nothing outside what was damaged changes.
    d.render();
    d.take_damage();
    d.set_verify(true);
    let bar = |d: &Desktop| d.back().px[..1280 * 32].to_vec();
    let before = bar(&d);
    d.surface_title(7, "A very long name of a letter that nobody would ever write, and so on.txt");
    d.render();
    assert!(bar(&d) != before);
    assert!(!d.trace.iter().any(|t| t.contains("changed outside")), "{:?}", d.trace);
}
