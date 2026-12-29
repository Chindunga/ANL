//! Windows that open, close, go down to the shelf and come up do it in steps; what the desktop knows of them is there at once,
//! and when a movement is over the screen is what it is without one.
use aurora_gfx::{desktop::Rect, App, Desktop, Event, Key};
mod common;
use common::{desktop, System};

fn moving() -> Desktop {
    let mut d = desktop();
    d.set_verify(true);
    // (Those that a new desktop begins with.)
    while let Some(app) = d.wins.last().map(|w| w.app) { d.close(app); }
    d.set_effect("windows", true);
    d.tick(1000, &mut System);
    d.render();
    d.take_damage();
    d.trace.clear();
    d
}

/// The place of a window, as whole pixels, with its shadow.
fn around(d: &Desktop, app: App) -> (usize, usize, usize, usize) {
    let r = d.wins.iter().find(|w| w.app == app).unwrap().r;
    ((r.x - 52.0).max(0.0) as usize, (r.y - 52.0).max(0.0) as usize, ((r.x + r.w) as usize + 52).min(1280), ((r.y + r.h) as usize + 66).min(800))
}
fn differs(a: &[u32], b: &[u32], (x0, y0, x1, y1): (usize, usize, usize, usize)) -> usize {
    (y0..y1).flat_map(|y| (x0..x1).map(move |x| y * 1280 + x)).filter(|&i| a[i] != b[i]).count()
}

/// Frames until nothing is due any more, each with what it shows; every changed pixel is in what it hands over.
fn frames(d: &mut Desktop, now: &mut u64) -> Vec<Vec<u32>> {
    let mut all = Vec::new();
    let mut before = d.back().px.clone();
    for _ in 0..60 {
        d.render();
        let (told, after) = (d.take_damage(), d.back().px.clone());
        let missed = (0..after.len()).filter(|&i| before[i] != after[i]).filter(|&i| !told.iter().any(|r| (r.x0..r.x1).contains(&((i % 1280) as u32)) && (r.y0..r.y1).contains(&((i / 1280) as u32)))).count();
        assert_eq!(missed, 0, "frame {}", all.len());
        before = after.clone();
        all.push(after);
        if d.next_wake() > *now + 16 { break; }
        *now += 16;
        d.tick(*now, &mut System);
    }
    let wrong: Vec<&String> = d.trace.iter().filter(|l| l.contains("differ from a full composition") || l.contains("changed outside")).collect();
    assert!(wrong.is_empty(), "{wrong:?}");
    all
}

#[test]
fn windows_move_and_end_as_without_it() {
    for rtl in [false, true] {
        let mut d = moving();
        d.locale.rtl = rtl;
        d.set_effect("windows", true);
        let mut now = 1000;
        frames(&mut d, &mut now);
        // The same desktop, whose windows do not move.
        let mut still = moving();
        still.locale.rtl = rtl;
        still.set_effect("windows", false);
        let mut there = 1000;
        frames(&mut still, &mut there);
        let mut both = |what: &dyn Fn(&mut Desktop), least: usize, word: &str| {
            let from = d.back().px.clone();
            what(&mut d);
            what(&mut still);
            let (a, b) = (frames(&mut d, &mut now), frames(&mut still, &mut there));
            assert!(a.last() == b.last(), "{word}: not the same in the end");
            assert_eq!(b.len(), 1, "{word}");
            if least == 0 { assert_eq!(a.len(), 1, "{word}"); return; }
            assert!(a.len() >= least && a.len() < 20, "{word}: {} frames", a.len());
            assert!(d.trace.iter().any(|l| l.starts_with("wm: ") && l.contains(word) && l.ends_with("step(s)")), "{word}: {:?}", d.trace);
            // It goes one way: with every step nearer to what it will be, and on the way it is neither the one nor the other.
            let whole = (0, 0, 1280, 800);
            let mid = &a[a.len() / 2];
            assert!(differs(mid, &from, whole) > 2000 && differs(mid, a.last().unwrap(), whole) > 2000, "{word}");
            d.trace.clear();
        };
        both(&|d| d.ensure_open(App::Files, &mut System), 8, "opened");
        both(&|d| d.ensure_open(App::Terminal, &mut System), 8, "opened");
        both(&|d| { d.surface_new(7, 300, 200, "Pad"); d.surface_commit(7); }, 8, "opened");
        // Bringing one to the front is no movement; it goes down to the shelf from there and comes up again.
        both(&|d| d.ensure_open(App::Files, &mut System), 0, "to the front");
        both(&|d| { d.handle(Event::Key(Key::Place(aurora_gfx::desktop::Way::Down)), &mut System); }, 10, "went down");
        both(&|d| d.ensure_open(App::Files, &mut System), 10, "came up");
        both(&|d| d.close(App::Files), 6, "closed");
        // One behind another goes at once.
        both(&|d| d.close(App::Terminal), 0, "behind");
        both(&|d| d.surface_gone(7), 6, "closed");
    }
}

#[test]
fn a_window_that_opens_takes_keys_and_presses_at_once() {
    let mut d = moving();
    d.ensure_open(App::Terminal, &mut System);
    d.render();
    d.tick(1016, &mut System);
    d.render();
    d.take_damage();
    // It is at less than half of its way, and what is typed goes in and shows in it.
    let on_the_way = d.back().px.clone();
    for c in "echo hello".chars() { d.handle(Event::Key(Key::Char(c)), &mut System); }
    assert_eq!(d.term.input, "echo hello");
    d.render();
    let place = around(&d, App::Terminal);
    assert!(differs(&on_the_way, &d.back().px, place) > 50);
    // Its title bar can be taken: it is under the pointer from then on, and moves no other way.
    let r = d.wins.iter().find(|w| w.app == App::Terminal).unwrap().r;
    d.handle(Event::Pointer { x: (r.x + r.w * 0.5) as i32, y: r.y as i32 + 10 }, &mut System);
    d.handle(Event::Button(true), &mut System);
    d.handle(Event::Pointer { x: (r.x + r.w * 0.5) as i32 + 40, y: r.y as i32 + 40 }, &mut System);
    d.render();
    assert!(d.trace.iter().any(|l| l.starts_with("wm: Terminal opened in")), "{:?}", d.trace);
    let after: Rect = d.wins.iter().find(|w| w.app == App::Terminal).unwrap().r;
    assert!(after.x > r.x + 20.0 && d.next_wake() > 1016 + 16);
}

#[test]
fn nothing_moves_when_it_must_not() {
    let steps = |d: &mut Desktop| {
        let mut now = 1000;
        d.ensure_open(App::Files, &mut System);
        let n = frames(d, &mut now).len();
        d.close(App::Files);
        n + frames(d, &mut now).len()
    };
    // Told not to, by any of the ways; or not known to be fast enough.
    let mut d = moving();
    assert!(steps(&mut d) > 12);
    d.set_effect("windows", false);
    assert_eq!(steps(&mut d), 2);
    d.set_effect("windows", true);
    d.set_effect("animations", false);
    assert_eq!(steps(&mut d), 2);
    d.set_effect("all", true);
    assert_eq!(steps(&mut d), 2);
    for _ in 0..4 { d.set_effect("all", true); d.render(); d.paced(3); }
    d.take_damage();
    assert!(steps(&mut d) > 12);
    d.hold_motion();
    assert_eq!(steps(&mut d), 2);
    d.set_effect("windows", true);
    d.access.reduce_motion = true;
    assert_eq!(steps(&mut d), 2);
}

#[test]
fn a_locked_screen_keeps_no_window_on_its_way() {
    let mut d = moving();
    d.ensure_open(App::Notes, &mut System);
    d.render();
    d.tick(1016, &mut System);
    d.lock("test", &mut System);
    assert!(d.trace.iter().any(|l| l.starts_with("wm: Notes opened in")));
    d.render();
    let locked = d.back().px.clone();
    d.tick(1032, &mut System);
    d.render();
    assert!(d.back().px == locked);
}
