//! What changes on the screen is reported: whatever a person and programs do, in any order, every changed pixel is in a
//! region the desktop hands over, and what it composes in parts is what it would compose whole. Otherwise a screen
//! would keep pieces of what was there before.
use aurora_gfx::scale::Scale;
use aurora_gfx::compositor::Side;
use aurora_gfx::desktop::{MediaDraw, MediaTick, Out, Way};
use aurora_gfx::provider::{ElevateReq, PromptReq};
use aurora_gfx::{App, Desktop, Event, Key};
mod common;
use common::fonts;
#[path = "common/full.rs"]
mod full;
use full::Full;

/// Numbers that look random and are the same every time.
struct Dice(u64);
impl Dice {
    fn roll(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % n
    }
}

const APPS: [App; 7] = [App::Files, App::Terminal, App::Notes, App::Settings, App::TaskManager, App::Software, App::Player];
/// A press the desktop finds the meaning of.
const fn held(mods: u8, key: u8) -> Key { Key::Stroke(aurora_gfx::keys::Stroke { mods, key }) }
const KEYS: [Key; 64] = [
    Key::Volume(1), Key::Volume(-1), Key::Volume(-1), Key::Volume(0),
    Key::Char('a'), Key::Char('s'), Key::Char(' '), Key::Char('1'), Key::Backspace, Key::Enter, Key::Escape, Key::Up, Key::Down, Key::Left, Key::Right, Key::Tab, Key::Tab, Key::BackTab,
    Key::Home, Key::End, Key::PageUp, Key::PageDown, Key::Delete, Key::Ctrl('f'), Key::Ctrl('a'), Key::ToggleFind, Key::TaskManager, Key::FocusShelf, Key::FocusMenus, Key::Copy,
    Key::CycleWindow(false), Key::CycleWindow(true), Key::CloseWindow, Key::MaximizeWindow, Key::SwitchTab(false), Key::Notifications, Key::Shift(Way::Down), Key::Shift(Way::Left),
    Key::Place(Way::Left), Key::Place(Way::Right), Key::Place(Way::Down), Key::Display(Way::Right), Key::Display(Way::Left), Key::MoveWindow, Key::SizeWindow, Key::MaximizeWindow,
    Key::Rename, Key::Ctrl('n'), Key::Ctrl('c'), Key::Ctrl('x'), Key::Ctrl('v'), Key::Ctrl('v'),
    Key::Erase, Key::Ctrl('a'), Key::Shift(Way::Right), Key::Shift(Way::Down), Key::ContextMenu, Key::ContextMenu,
    held(8, b'E'), held(8, b'E'), held(8, b'Q'), held(4, 0x94), held(8, b'='), held(8, 0x9A),
];

/// Does one thing, and says what.
fn act(d: &mut Desktop, p: &mut Full, dice: &mut Dice, now: &mut u64) -> String {
    let (w, h) = (d.total_w(), 800);
    match dice.roll(46) {
        0..=13 => { let k = KEYS[dice.roll(KEYS.len())]; d.handle(Event::Key(k), p); format!("{k:?}") }
        14..=17 => { let (x, y) = (dice.roll(w) as i32, dice.roll(h) as i32); d.handle(Event::Pointer { x, y }, p); format!("pointer {x},{y}") }
        18..=22 => {
            // Something to press, as the reader knows it: windows, their buttons, the bar, the shelf.
            fn all(n: &aurora_gfx::a11y::Node, out: &mut Vec<aurora_gfx::desktop::Rect>) { out.push(n.bounds); for c in &n.children { all(c, out); } }
            let mut v = Vec::new(); all(&d.a11y_tree(), &mut v);
            let r = v[dice.roll(v.len())];
            let (x, y) = if dice.roll(3) == 0 { (r.x + r.w * 0.5, r.y + 12.0) } else { (r.x + r.w * 0.5, r.y + r.h * 0.5) };
            d.handle(Event::Pointer { x: x as i32, y: y as i32 }, p);
            if dice.roll(6) == 0 { d.handle(Event::Menu, p); return format!("menu at {x:.0},{y:.0}"); }
            d.handle(Event::Button(true), p);
            let drag = dice.roll(4) == 0;
            if drag {
                for _ in 0..1 + dice.roll(3) {
                    d.render();
                    d.handle(Event::Pointer { x: x as i32 + dice.roll(300) as i32 - 150, y: y as i32 + dice.roll(200) as i32 - 100 }, p);
                    if dice.roll(3) == 0 { *now += 60; d.tick(*now, p); }
                    // A program whose window is held may give text to drag.
                    if dice.roll(3) == 0 { d.surface_drag(7 + dice.roll(3) as u32, "some text from it ".repeat(dice.roll(4))); }
                }
                d.render();
            }
            d.handle(Event::Button(false), p);
            format!("click {x:.0},{y:.0}{}", if drag { " dragged" } else { "" })
        }
        23 => { let n = dice.roll(9) as i32 - 4; d.handle(Event::Wheel(n), p); format!("wheel {n}") }
        24..=25 => { let n = dice.roll(90); d.notify(&format!("Note {n}"), &"some words ".repeat(1 + n % 7), n % 3 == 0); "notify".into() }
        26..=30 => { *now += [10, 25, 25, 100, 400, 1000, 5000][dice.roll(7)]; d.tick(*now, p); "tick".into() }
        31 => { let a = APPS[dice.roll(APPS.len())]; d.ensure_open(a, p); format!("open {a:?}") }
        32 => { let a = APPS[dice.roll(APPS.len())]; d.close(a); format!("close {a:?}") }
        33 => { d.set_clock(format!("Fri 1 Jan  {:02}:{:02}", dice.roll(24), dice.roll(60))); "clock".into() }
        34 => { let n = dice.roll(5) as u8; d.set_net(n); format!("net {n}") }
        35..=36 => {
            let id = 7 + dice.roll(3) as u32;
            match dice.roll(8) {
                0..=1 => {
                    let prog = ["", "", "paint", "sketch", "tunes"][dice.roll(5)];
                    d.meet(prog, p);
                    d.surface_from(prog, id, 200 + dice.roll(200), 120 + dice.roll(100), "Pad");
                    format!("program window of {prog:?}")
                }
                2..=3 => { d.surface_commit(id); "program frame".into() }
                4 => { d.surface_title(id, &format!("Pad {}", dice.roll(100))); "program title".into() }
                5 => { d.surface_resize(id, 180 + dice.roll(200), 120 + dice.roll(100)); "program size".into() }
                6 => { let want = [0, 0, 100, 125][dice.roll(4)]; format!("program scale {want}: {:?}", d.surface_scale(id, want).map(|s| s.1)) }
                _ => { d.surface_gone(id); "program gone".into() }
            }
        }
        37 => {
            let (k, v) = [("text", "100"), ("text", "130"), ("contrast", "on"), ("contrast", "off"), ("reader", "on"), ("reader", "off"), ("motion", "reduce"), ("motion", "full"), ("zoom", "2"), ("zoom", "1"), ("locale", "de-DE"), ("locale", "en-US"), ("locale", "ar-EG")][dice.roll(13)];
            d.access_command(k, v); format!("{k} {v}")
        }
        40 => { d.open_media("/public/song.mp3", p); "play".into() }
        41..=43 => {
            // Every part of what the Player does by itself: a picture, a level meter, the time.
            let pic = vec![0x40_80_C0; 64 * 36];
            let levels = vec![0.5; 16];
            let kind = dice.roll(3);
            let t = MediaTick {
                frame: (kind == 1).then_some((&pic[..], 64, 36)), levels: (kind == 2).then_some(&levels[..]), pos_ms: *now % 5000, dur_ms: 5000, playing: dice.roll(4) == 0,
                ended: false, presented: 0, dropped: 0, error: None, audio_failed: false,
            };
            let before = d.back().px.clone();
            let r = d.media_tick(t);
            // It goes to the display at once, if nothing else is to be drawn first.
            let (wide, shown) = (d.back().pw, match r { MediaDraw::Rect(x0, y0, x1, y1) => d.back().touched((x0, y0, x1, y1)), _ => (0, 0, 0, 0) });
            let out = |i: usize| !(shown.0..shown.2).contains(&(i % wide)) || !(shown.1..shown.3).contains(&(i / wide));
            assert!(before.iter().zip(&d.back().px).enumerate().all(|(i, (a, b))| a == b || !out(i)), "{r:?}");
            format!("playback {kind}")
        }
        45 => {
            // Something is dragged: an icon of the shelf, or what is under the pointer, over the shelf and beside it.
            let shelf = |dice: &mut Dice| (420 + dice.roll(440) as i32, 742 + dice.roll(34) as i32);
            let any = |dice: &mut Dice| (dice.roll(1280) as i32, dice.roll(800) as i32);
            let (x, y) = if dice.roll(3) > 0 { shelf(dice) } else { any(dice) };
            d.handle(Event::Pointer { x, y }, p);
            d.handle(Event::Button(true), p);
            for _ in 0..1 + dice.roll(4) {
                let (x, y) = if dice.roll(3) > 0 { shelf(dice) } else { any(dice) };
                d.handle(Event::Pointer { x, y }, p);
                if dice.roll(2) == 0 { d.render(); }
            }
            match dice.roll(6) { 0 => {} 1 => { d.handle(Event::Key(Key::Escape), p); } 2 => { d.handle(Event::Menu, p); } _ => { d.handle(Event::Button(false), p); } }
            format!("drag from {x},{y}")
        }
        44 => {
            // What the kernel says of the machine, and the bar's speaker.
            let some = |dice: &mut Dice| (dice.roll(4) > 0).then(|| (dice.roll(101) as u8, dice.roll(2) == 0));
            if dice.roll(2) == 0 {
                let keys = aurora_gfx::intl::layout::Chosen::parse(["us", "he,us", "de,fr,ru"][dice.roll(3) as usize]).unwrap();
                d.set_machine(aurora_gfx::provider::Machine { volume: some(dice), battery: some(dice), keys, caps: dice.roll(3) == 0, saver: dice.roll(4) == 0 });
                return "machine".into();
            }
            if dice.roll(4) == 0 { d.handle(Event::Key(Key::NextKeyboard), p); return "next keyboard".into(); }
            let (x, y) = (1280 - 14 - 14 - 36 - 12 - 36 * dice.roll(2) as i32, 12);
            let x = if d.locale.rtl { 1279 - x } else { x };
            d.handle(Event::Pointer { x, y }, p); d.handle(Event::Button(true), p); d.handle(Event::Button(false), p);
            if dice.roll(2) == 0 { d.handle(Event::Wheel(dice.roll(5) as i32 - 2), p); }
            format!("speaker {x}")
        }
        38 => match dice.roll(3) {
            0 => { p.question = Some(PromptReq { app: "paint".into(), perm: 1, what: "/home/alice/x".into() }); "asks".into() }
            1 => { p.rights = Some(ElevateReq { program: "tool".into(), pid: 9, user: "alice".into(), reason: "to help".into() }); "asks for rights".into() }
            _ => { p.question = None; p.rights = None; "asks no more".into() }
        },
        _ => match dice.roll(5) {
            4 => { let s = [None, Some(100), Some(125), Some(150), Some(200)][dice.roll(5)]; d.set_scale(s); format!("scale {s:?}") }
            0 => { let side = [Side::Right, Side::Right, Side::Left, Side::Above, Side::Below][dice.roll(5)]; let o = [Out { w: 640, h: 480, side, of: 0, id: 2, along: 0 }]; let n = dice.roll(2); d.set_outputs(&o[..n]).expect("fits"); format!("{n} more screens") }
            1 if dice.roll(2) == 0 => {
                // Another language, and with it perhaps the other side.
                let tag = ["ar-EG", "he-IL", "de-DE", "en-GB"][dice.roll(4)];
                d.access_command("locale", tag);
                format!("locale {tag}")
            }
            1 => { d.set_theme(dice.roll(2) == 0); "theme".into() }
            _ => { d.print(&["a line".into(), "another".into()]); "print".into() }
        },
    }
}

/// The frames of one run that left something on the screen, and after what.
fn run(seed: u64) -> Vec<String> {
    let mut wrong = Vec::new();
    let (mut dice, p, mut now) = (Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1), &mut Full::default(), 1000u64);
    // Every other one on a screen with smaller pixels.
    let scale = Scale::from_percent([100, 200, 100, 125, 100, 150, 100, 250, 100, 175][(seed % 10) as usize]).unwrap();
    let mut d = Desktop::on_screen_of(scale.px(1280), scale.px(800), Some(scale), fonts(), p, Vec::new(), "08:30".into());
    d.set_verify(true);
    // Every other run on a desktop that runs from the right. (The words are those of the last run otherwise.)
    d.access_command("locale", "en-GB");
    d.locale.rtl = seed / 2 % 2 == 0;
    // In two of three runs windows move when they open and close.
    d.set_effect("windows", seed % 3 != 0);
    d.render();
    d.take_damage();
    let mut last: Vec<String> = Vec::new();
    for step in 0..400 {
        if d.status().contains("locked=true") { break; }
        last.push(act(&mut d, p, &mut dice, &mut now));
        if dice.roll(4) == 0 { continue; } // two things in one frame
        d.trace.clear();
        d.render();
        d.take_damage();
        for t in d.trace.iter().filter(|t| t.contains("changed outside") || t.contains("differ from a full composition")) {
            let n = last.len().saturating_sub(6);
            wrong.push(format!("{} | {t} | run {seed} step {step} | {}", last[n..].join(", "), d.status()));
        }
        if last.len() > 40 { last.drain(..20); }
    }
    wrong
}

/// `DAMAGE_RUNS=200` looks longer (about two seconds each), `DAMAGE_FIRST=1000` elsewhere. Every other processor takes a
/// share, in processes: the desktop's language is one for the whole process.
#[test]
fn every_changed_pixel_is_reported() {
    let number = |name: &str, or: u64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
    let (first, runs) = (number("DAMAGE_FIRST", 1), number("DAMAGE_RUNS", 6));
    let shares = std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2)).min(runs as usize) as u64;
    let step = number("DAMAGE_STEP", 0);
    if step > 0 || shares < 2 {
        let wrong: Vec<String> = (first..first + runs).step_by(step.max(1) as usize).flat_map(run).collect();
        for w in wrong.iter().take(60) { println!("{w}"); }
        assert!(wrong.is_empty(), "{} frames left something on the screen", wrong.len());
        return;
    }
    let me = std::env::current_exe().expect("this program");
    let all: Vec<_> = (0..shares).map(|k| std::process::Command::new(&me).args(["--exact", "every_changed_pixel_is_reported", "--nocapture"])
        .env("DAMAGE_FIRST", (first + k).to_string()).env("DAMAGE_RUNS", (runs - k).to_string()).env("DAMAGE_STEP", shares.to_string())
        .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().expect("a second process")).collect();
    let mut good = true;
    for c in all {
        let out = c.wait_with_output().expect("its end");
        if !out.status.success() { good = false; println!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)); }
    }
    assert!(good, "frames left something on the screen");
}

/// A minimised window that is the last in the order comes back: the one that had the focus until then loses its deeper shadow.
#[test]
fn a_window_that_comes_back_takes_the_focus() {
    let p = &mut Full::default();
    let mut d = Desktop::new(1280, 800, fonts(), p, Vec::new(), "08:30".into());
    d.set_verify(true);
    d.set_outputs(&[Out { w: 640, h: 480, side: Side::Right, of: 0, id: 2, along: 0 }]).expect("fits");
    d.close(App::Terminal);
    d.ensure_open(App::Player, p);
    d.handle(Event::Key(Key::MaximizeWindow), p);
    d.ensure_open(App::Notes, p);
    d.render();
    let r = d.wins.last().unwrap().r;
    // Its second button puts it on the shelf.
    d.handle(Event::Pointer { x: (r.x + r.w) as i32 - 80, y: r.y as i32 + 20 }, p);
    d.handle(Event::Button(true), p);
    d.handle(Event::Button(false), p);
    assert!(d.wins.iter().any(|w| w.min && w.app == App::Notes) && d.wins.last().is_some_and(|w| w.app == App::Player));
    for _ in 0..4 { d.render(); d.take_damage(); }
    d.trace.clear();
    d.ensure_open(App::Notes, p);
    d.render();
    assert!(!d.trace.iter().any(|t| t.contains("changed outside") || t.contains("differ from")), "{:?}", d.trace);
}

/// While a toast slides in at the edge of its screen, what the screen beside it shows is not in its glass.
#[test]
fn a_toast_blurs_only_its_own_screen() {
    use aurora_gfx::{canvas::Canvas, lock};
    let t = lock::Toast { title: "Note".into(), body: "some words".into(), warn: false, since: 1, until: 9, ..Default::default() };
    let drawn = |beside: u32| {
        let mut cv = Canvas::new(800, 200, 0x204060);
        cv.fill_rect(400, 0, 400, 200, beside, 1.0);
        lock::toast(&mut cv, &mut fonts(), &t, 0x40_80_C0, 100.0, 400);
        assert!((0..200).all(|y| cv.px[y * 800 + 400..(y + 1) * 800].iter().all(|p| *p == cv.px[400])));
        (0..200).flat_map(|y| cv.px[y * 800..y * 800 + 400].to_vec()).collect::<Vec<u32>>()
    };
    assert!(drawn(0) == drawn(0xFF_FFFF));
    // From the right too; and the screen beside it can be drawn on afterwards as before.
    let mut cv = Canvas::new(800, 200, 0);
    cv.turned(400, |cv| {
        lock::toast(cv, &mut fonts(), &t, 0x40_80_C0, 0.0, 400);
        assert!((0..200).all(|y| cv.px[y * 800 + 400..(y + 1) * 800].iter().all(|p| *p == 0)) && cv.px.iter().any(|p| *p != 0));
        cv.turn(0);
        assert_eq!(cv.clip(), (0, 0, 800, 200));
    });
}

/// A program that draws again what its window shows already costs the screen nothing; anything else that comes with such a
/// frame is still shown.
#[test]
fn a_frame_that_changes_nothing_shows_nothing() {
    let p = &mut Full::default();
    for verify in [false, true] {
        let mut d = Desktop::new(1280, 800, fonts(), p, Vec::new(), "08:30".into());
        d.set_verify(verify);
        let addr = d.surface_new(7, 200, 100, "Pad").expect("room for it") as *mut u32;
        for _ in 0..3 { d.surface_commit(7); d.render(); d.take_damage(); }
        let shown = d.back().px.clone();
        d.surface_commit(7);
        d.render();
        assert_eq!(d.take_damage(), [], "the same picture again");
        assert!(d.back().px == shown);

        // SAFETY: the window's pixels, 200 x 100, stay where they are until its size changes.
        unsafe { addr.add(200 * 10 + 5).write(0x12_3456) };
        d.surface_commit(7);
        d.render();
        let changed: Vec<usize> = d.back().px.iter().zip(&shown).enumerate().filter(|(_, (a, b))| a != b).map(|(i, _)| i).collect();
        let [at] = changed[..] else { panic!("{} pixels changed", changed.len()) };
        let (x, y) = ((at % 1280) as u32, (at / 1280) as u32);
        let v = d.take_damage();
        assert!(v.iter().any(|r| (r.x0..r.x1).contains(&x) && (r.y0..r.y1).contains(&y)) && v.iter().map(|r| r.area()).sum::<u64>() < 10_000, "{v:?}");

        // The pointer moved meanwhile: where it was and where it is.
        d.handle(Event::Pointer { x: 900, y: 600 }, p);
        d.surface_commit(7);
        let before = d.back().px.clone();
        d.render();
        let v = d.take_damage();
        assert!(!v.is_empty() && v.iter().map(|r| r.area()).sum::<u64>() < 10_000, "{v:?}");
        for (i, _) in d.back().px.iter().zip(&before).enumerate().filter(|(_, (a, b))| a != b) {
            assert!(v.iter().any(|r| (r.x0..r.x1).contains(&((i % 1280) as u32)) && (r.y0..r.y1).contains(&((i / 1280) as u32))), "{i} changed, not in {v:?}");
        }
        d.surface_commit(7);
        d.render();
        assert_eq!(d.take_damage(), [], "the pointer rests");
        // A frame nobody gave a reason for is shown whole, as before.
        d.render();
        assert_eq!(d.take_damage().iter().map(|r| r.area()).sum::<u64>(), 1280 * 800);
        assert!(!d.trace.iter().any(|t| t.contains("changed outside")), "{:?}", d.trace);
    }
}

/// Whatever is looked for and found, however long its name, stays in the panel.
#[test]
fn find_keeps_to_its_panel() {
    use aurora_gfx::{canvas::Canvas, chrome::{self, FindView}, provider::Found};
    use udsp::{Kind, Visibility};
    let long = |n: usize| "WordWordWord ".repeat(n);
    let hits = |n: usize| -> Vec<Found> { (0..n).map(|i| Found { name: long(30), path: format!("/home/{}/{}", if i == 0 { "alice" } else { "bob" }, long(60)), kind: Kind::Document, vis: Visibility::Public }).collect() };
    for (query, n, turned) in [(String::new(), 0, false), (long(3), 0, false), (long(3), 0, true), ("W".repeat(36), 5, false), (long(2), 5, true)] {
        let mut cv = Canvas::new(1280, 800, 0);
        cv.no_shadows = true;
        cv.turned(if turned { 1280 } else { 0 }, |cv| {
            let (px, py, pw, ph) = chrome::find_rect(1280.0, chrome::FIND_ROWS);
            let (x0, y0, x1, y1) = (px as usize, py as usize, (px + pw) as usize + 1, (py + ph) as usize + 1);
            let b = cv.blur_region(x0, y0, x1, y1, 16);
            let v = FindView { query: &query, sel: 0, hits: &hits(n), signs: &[], user: &long(9), admin: false, accent: 0x40_80_C0 };
            chrome::find_panel(cv, &mut fonts(), &v, &b, 1280.0);
        });
        let (px, py, pw, ph) = chrome::find_rect(1280.0, n);
        let outside = cv.px.iter().enumerate().filter(|(i, p)| { let (x, y) = ((i % 1280) as f32, (i / 1280) as f32); **p != 0 && !(x >= px - 2.0 && x < px + pw + 2.0 && y >= py - 2.0 && y < py + ph + 2.0) }).count();
        assert_eq!(outside, 0, "{query} {n} {turned}");
    }
}

/// A film goes to the screen past the composition. At the edge of its window, where a pixel is half the window's outline, it leaves
/// what the composition has there.
#[test]
fn a_film_stays_inside_its_window() {
    for (scale, x) in [125, 150, 175, 200, 250].into_iter().flat_map(|s| (300..304).map(move |x| (s, x))) {
        let p = &mut Full::default();
        let s = Scale::from_percent(scale).unwrap();
        let mut d = Desktop::on_screen_of(s.px(1280), s.px(800), Some(s), fonts(), p, Vec::new(), "08:30".into());
        d.open_media("/public/film.avi", p);
        d.render();
        // With the outline of the keyboard around it.
        d.handle(Event::Key(Key::Place(Way::Left)), p);
        d.wins.last_mut().unwrap().r.x = x as f32;
        d.set_theme(!d.dark);
        d.render();
        let pic = vec![0xFF_FF_FF; 64 * 36];
        let film = |d: &mut Desktop, pos_ms| d.media_tick(MediaTick { frame: Some((&pic[..], 64, 36)), levels: None, pos_ms, dur_ms: 5000, playing: true, ended: false, presented: 1, dropped: 0, error: None, audio_failed: false });
        film(&mut d, 0);
        d.render();
        let r = film(&mut d, 10);
        assert!(matches!(r, MediaDraw::Rect(a, ..) if a as i32 == x + 5), "{r:?}");
        let quick = d.back().px.clone();
        // All of it anew. (The picture itself has light from the title on it then, so only the window's sides are looked at.)
        let dark = d.dark;
        d.set_theme(!dark);
        d.set_theme(dark);
        d.render();
        let wide = d.back().pw;
        let end = x + d.wins.last().unwrap().r.w as i32;
        let sides = [s.first(x - 4)..s.after(x + 8), s.first(end - 8)..s.after(end + 4)];
        let off = quick.iter().zip(&d.back().px).enumerate().filter(|(i, (a, b))| a != b && sides.iter().any(|s| s.contains(&((i % wide) as i32)))).count();
        assert_eq!(off, 0, "at {scale} %, {x}");
    }
}
