//! The window that has the keyboard looks different from those behind it, in every look, and only while it has it.
use aurora_gfx::surface::contrast;
use aurora_gfx::{App, Key};
mod common;
#[path = "common/full.rs"]
mod full;
#[path = "common/scenes.rs"]
mod scenes;
use scenes::*;

fn place(o: &One, app: App) -> aurora_gfx::desktop::Rect { o.d.wins.iter().find(|w| w.app == app).unwrap().r }
/// The pixels of a window's own picture from `x`, `y` on.
fn part(o: &One, app: App, (x, y, w, h): (usize, usize, usize, usize)) -> Vec<u32> {
    let b = o.d.wins.iter().find(|w| w.app == app).unwrap().body().unwrap();
    (y..y + h).flat_map(|y| b.px[y * b.pw + x..y * b.pw + x + w].to_vec()).collect()
}
/// The title bar.
fn bar(o: &One, app: App) -> Vec<u32> { part(o, app, (0, 0, place(o, app).w as usize, 46)) }
fn title(words: &[aurora_gfx::text::Written], name: &str) -> f32 { words.iter().filter(|w| w.text == name).map(|w| contrast(w.ink, w.ground)).fold(0.0, f32::max) }

#[test]
fn one_window_is_in_front() {
    for look in ["light", "dark", "contrast"] {
        let mut o = One::looking(false, look, None, |o| { o.d.open_file("/home/alice/letter.txt", &mut o.p); });
        for app in ALL_WINDOWS { o.d.ensure_open(app, &mut o.p); o.draw(); }
        // As each looks behind another, but for the last.
        let behind: Vec<_> = ALL_WINDOWS.iter().map(|&a| bar(&o, a)).collect();
        for (i, app) in ALL_WINDOWS.into_iter().enumerate() {
            o.words.clear();
            o.d.ensure_open(app, &mut o.p);
            o.draw();
            assert_eq!(o.d.focused(), Some(app));
            let now = bar(&o, app);
            if i + 1 < ALL_WINDOWS.len() { assert_ne!(now, behind[i], "{look}: {app:?} in front looks as it does behind"); }
            for (k, other) in ALL_WINDOWS.into_iter().enumerate() {
                if other != app && k + 1 < ALL_WINDOWS.len() { assert_eq!(bar(&o, other), behind[k], "{look}: {other:?} behind {app:?}"); }
            }
            // A quiet title can still be read, and stands out less than that of the window in front.
            if app == App::Software {
                let (clear, quiet) = (title(&o.words.concat(), "Software"), title(&{ o.words.clear(); o.d.ensure_open(App::Settings, &mut o.p); o.draw(); o.words.concat() }, "Software"));
                if look == "contrast" { assert_eq!(clear, quiet); } else { assert!(quiet >= 4.5 && clear > quiet * 1.8, "{look}: {clear} in front, {quiet} behind"); }
                o.d.ensure_open(App::Software, &mut o.p);
                o.draw();
            }
        }
    }
}

/// In high contrast nothing is quiet; the edge of the window in front is thick.
#[test]
fn with_high_contrast_the_edge_says_it() {
    let mut o = One::looking(false, "contrast", None, |o| { o.d.ensure_open(App::Terminal, &mut o.p); o.draw(); });
    o.d.ensure_open(App::Files, &mut o.p);
    o.draw();
    let white = |o: &One, app| { let h = place(o, app).h as usize; part(o, app, (0, h / 2, 8, 1)).iter().filter(|p| **p & 0xFF_FFFF == 0xFF_FFFF).count() };
    assert_eq!((white(&o, App::Files), white(&o, App::Terminal)), (3, 1));
    o.d.ensure_open(App::Terminal, &mut o.p);
    o.draw();
    assert_eq!((white(&o, App::Files), white(&o, App::Terminal)), (1, 3));
}

/// The Terminal's caret is filled only while what is typed goes there.
#[test]
fn the_caret_says_where_typing_goes() {
    let mut o = One::new(false, |o| o.d.ensure_open(App::Terminal, &mut o.p));
    for c in "look".chars() { o.key(Key::Char(c)); }
    let caret = |o: &mut One| {
        let r = place(o, App::Terminal);
        let b = aurora_gfx::apps::term_spot(&mut o.d.fonts, &o.d.term, r.w, r.h, None).unwrap();
        let p = part(o, App::Terminal, (b.x as usize + 4, (b.y + b.h * 0.5) as usize - 2, 3, 4));
        (p.iter().all(|c| *c == p[0]), p[0])
    };
    let (even, full) = caret(&mut o);
    o.d.ensure_open(App::Notes, &mut o.p);
    o.draw();
    let (hollow, ground) = caret(&mut o);
    assert!(even && hollow && full != ground, "{even} {full:06x} {hollow} {ground:06x}");
    // Find takes the keys and is over everything: the window under it stays in front.
    o.d.ensure_open(App::Terminal, &mut o.p);
    o.draw();
    let before = bar(&o, App::Terminal);
    o.key(Key::ToggleFind);
    assert_eq!(bar(&o, App::Terminal), before);
}

/// Closing the window in front, or putting it away, gives the front to the next one.
#[test]
fn the_next_one_comes_to_the_front() {
    let mut o = One::new(false, |o| { o.d.ensure_open(App::Terminal, &mut o.p); o.draw(); o.d.ensure_open(App::Settings, &mut o.p); });
    let quiet = bar(&o, App::Terminal);
    o.key(Key::CloseWindow);
    assert_eq!(o.d.focused(), Some(App::Terminal));
    let clear = bar(&o, App::Terminal);
    assert_ne!(clear, quiet);
    // A press on a window behind.
    let f = place(&o, App::Files);
    o.press(f.x + f.w - 100.0, f.y + f.h - 60.0);
    assert_eq!(o.d.focused(), Some(App::Files));
    assert_eq!(bar(&o, App::Terminal), quiet);
}
