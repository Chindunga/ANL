//! A desktop that runs from the right does what the other does: everything over the windows stands at the mirrored place,
//! says the same and answers a press there, a wheel, and the arrow keys the other way round.
use aurora_gfx::a11y::{Node, Role};
use aurora_gfx::{chrome, centre, Event, Key};
mod common;
#[path = "common/full.rs"]
mod full;
#[path = "common/scenes.rs"]
mod scenes;
use scenes::*;

#[test]
fn everything_over_the_windows_is_mirrored_and_does_the_same() {
    for (what, scene) in SCENES {
        let (mut left, mut right) = (One::new(false, scene), One::new(true, scene));
        assert_eq!(left.told(), right.told(), "{what}");
        let (a, b) = (left.over(), right.over());
        assert_eq!(a.len(), b.len(), "{what}");
        let mut pressed = 0;
        for (a, b) in a.iter().zip(&b) {
            assert_eq!((a.role, &a.name), (b.role, &b.name), "{what}");
            // Menus hang from the side of their title where the words begin; the mirrored place is that too.
            assert!((a.bounds.x - (W - b.bounds.x - b.bounds.w)).abs() < 1.01 && a.bounds.y == b.bounds.y, "{what}: {} is at {:?}, and {:?} from the right", a.name, a.bounds, b.bounds);
            // (A press on the windows shown in turn is for the window under them, and windows stay where they are.)
            if a.role == Role::Status || a.bounds.w >= W - 1.0 || what == "windows in turn" { continue; }
            let (y, dx) = (a.bounds.y + a.bounds.h * 0.5, a.bounds.w * 0.3);
            let (mut l, mut r) = (One::new(false, scene), One::new(true, scene));
            // Not the middle: that would be right for a slider either way.
            l.press_over(a.bounds.x + dx, y);
            r.press_over(a.bounds.x + dx, y);
            assert_eq!(l.told(), r.told(), "{what}: a press on {}", a.name);
            pressed += 1;
        }
        println!("{what}: {pressed} pressed");
        assert!(pressed > 0 || what == "windows in turn", "{what}");
        // The keys: Left there is Right here.
        for (k, other) in [(Key::Right, Key::Left), (Key::Left, Key::Right), (Key::Down, Key::Down), (Key::Tab, Key::Tab)] {
            // (A window's own Left and Right are looked at with the windows.)
            if matches!(what, "the desktop" | "a notification" | "wi-fi" | "windows in turn") { continue; }
            let (mut l, mut r) = (One::new(false, scene), One::new(true, scene));
            for _ in 0..3 { l.key(k); r.key(other); assert_eq!(l.told(), r.told(), "{what}: {k:?}"); }
        }
    }
}

/// What of the bar the screen reader is not told of, and a wheel over the speaker.
#[test]
fn the_bar_answers_where_it_is_drawn() {
    let clock = centre::clock_rect(W);
    let at = |b: (f32, f32, f32, f32)| (b.0 + b.2 * 0.3, 14.0);
    for (what, (x, y)) in [("the mark", at(chrome::bar_mark())), ("find", at(chrome::bar_find_pill(W, true))), ("wi-fi", at(chrome::bar_signal(W, true))), ("the speaker", at(chrome::bar_speaker(W, true))),
        ("who is here", at(chrome::bar_avatar(W))), ("the clock", (clock.x + 4.0, 14.0)), ("the battery", at(chrome::bar_battery(W))), ("nothing", (500.0, 14.0)), ("the end", (W - 1.0, 14.0))] {
        let (mut l, mut r) = (One::new(false, |_| ()), One::new(true, |_| ()));
        l.press_over(x, y);
        r.press_over(x, y);
        let told = l.told();
        assert_eq!(told, r.told(), "{what}");
        assert_eq!(told.0.is_empty(), matches!(what, "the battery" | "nothing" | "the end"), "{what}: {:?}", told.0);
        for o in [&mut l, &mut r] { o.d.handle(Event::Wheel(-1), &mut o.p); }
        assert_eq!(l.told(), r.told(), "the wheel over {what}");
    }
}
