//! Windows that open, close, go down to the shelf and come up do it in steps; what the desktop knows of them is there at once,
//! and when a movement is over the screen is what it is without one.
use aurora_gfx::{desktop::Rect, scale::Scale, App, Desktop, Event, Key};
mod common;
use common::{desktop, fonts, System};

fn moving() -> Desktop { begun(desktop()) }
fn begun(mut d: Desktop) -> Desktop {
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
    let s = d.scale();
    for _ in 0..60 {
        d.render();
        let wide = d.back().pw;
        let told: Vec<_> = d.take_damage().iter().map(|r| (s.reach(r.x0 as i32, r.x1 as i32), s.reach(r.y0 as i32, r.y1 as i32))).collect();
        let after = d.back().px.clone();
        let missed = (0..after.len()).filter(|&i| before[i] != after[i]).filter(|&i| !told.iter().any(|(x, y)| (x.0..x.1).contains(&((i % wide) as i32)) && (y.0..y.1).contains(&((i / wide) as i32)))).count();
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

/// The screen with what the display driver puts over it.
fn on_the_screen(d: &Desktop) -> Vec<u32> {
    let mut px = d.back().px.clone();
    if let Some((l, picture)) = d.layer() {
        assert_eq!(l.pixels(aurora_gfx::gpulayer::room(1280, 800)), Some(picture.len()), "{l:?}");
        l.show(picture, &mut px, 1280, 800);
    }
    px
}

/// Where the display driver composes layers, the window goes its way on one: the picture is the same, and of the desktop nothing
/// is drawn again meanwhile.
#[test]
fn on_a_gpu_layer_it_looks_the_same() {
    let (mut gpu, mut cpu) = (moving(), moving());
    gpu.layers_ok = true;
    let mut now = 1000;
    let mut both = |what: &dyn Fn(&mut Desktop), way: &str, steps: usize| {
        what(&mut gpu);
        what(&mut cpu);
        let mut pictures = std::collections::HashSet::new();
        for step in 0..=steps {
            // (The pointer goes over it all the while.)
            for d in [&mut gpu, &mut cpu] {
                d.handle(Event::Pointer { x: 700 + 9 * step as i32, y: 380 - 7 * step as i32 }, &mut System);
                d.render();
            }
            let told: u32 = gpu.take_damage().iter().map(|r| (r.x1 - r.x0) * (r.y1 - r.y0)).sum();
            cpu.take_damage();
            assert_eq!(gpu.layer().is_some(), step < steps, "{way}, step {step} of {steps}");
            if let Some((l, _)) = gpu.layer() { pictures.insert(l.seq); }
            assert!(step == 0 || step == steps || told == 0, "{way}, step {step}: {told} pixels of the desktop were presented");
            let (a, b) = (on_the_screen(&gpu), on_the_screen(&cpu));
            // Both smooth in their own way, and the processor's window stops at the bar; at rest there is no difference.
            let far = if step == steps { 0 } else { 6 };
            let off = |i: &usize| [0, 8, 16].iter().any(|s| (a[*i] >> s & 255).abs_diff(b[*i] >> s & 255) > far);
            let wrong: Vec<usize> = (1280 * 40..a.len()).filter(off).collect();
            assert!(wrong.len() <= if step == steps { 0 } else { 300 }, "{way}, step {step}: {} pixels, first at {:?}", wrong.len(), wrong.first().map(|i| (i % 1280, i / 1280)));
            now += 16;
            for d in [&mut gpu, &mut cpu] { d.tick(now, &mut System); }
        }
        assert_eq!(pictures.len(), 1, "{way}: its picture was made again");
        let said = format!("{way} in {steps} step(s) on a GPU layer");
        assert!(gpu.trace.iter().any(|l| l.starts_with("wm: ") && l.ends_with(&said)), "{way}: {:?}", gpu.trace);
        let wrong: Vec<&String> = gpu.trace.iter().filter(|l| l.contains("differ from a full composition") || l.contains("changed outside")).collect();
        assert!(wrong.is_empty(), "{wrong:?}");
        gpu.trace.clear();
    };
    both(&|d| d.ensure_open(App::Terminal, &mut System), "opened", 10);
    both(&|d| d.ensure_open(App::Files, &mut System), "opened", 10);
    both(&|d| { d.handle(Event::Key(Key::Place(aurora_gfx::desktop::Way::Down)), &mut System); }, "went down", 13);
    both(&|d| d.ensure_open(App::Files, &mut System), "came up", 13);
    both(&|d| d.close(App::Files), "closed", 8);
}

/// It is over everything, so it is not used where something else is over the windows, and a computer need not be fast for it.
#[test]
fn a_gpu_layer_is_used_when_it_can_be() {
    let steps = |d: &mut Desktop, app: App| {
        let mut now = 1000;
        d.trace.clear();
        d.ensure_open(app, &mut System);
        frames(d, &mut now);
        let said = d.trace.iter().find(|l| l.contains("opened in")).cloned();
        d.close(app);
        frames(d, &mut now);
        said.map(|l| l.ends_with("on a GPU layer"))
    };
    let mut d = moving();
    d.layers_ok = true;
    assert_eq!(steps(&mut d, App::Files), Some(true));
    // As nothing says how fast it is: with layers, but not without.
    d.set_effect("all", true);
    assert_eq!(steps(&mut d, App::Files), Some(true));
    d.layers_ok = false;
    assert_eq!(steps(&mut d, App::Files), None);
    d.set_effect("windows", true);
    assert_eq!(steps(&mut d, App::Files), Some(false));
    d.layers_ok = true;
    // The notifications are open: the window goes below them.
    d.handle(Event::Key(Key::Notifications), &mut System);
    assert_eq!(steps(&mut d, App::Files), Some(false));
    d.handle(Event::Key(Key::Notifications), &mut System);
    // What comes over it on its way ends that; and it draws no more once the driver cannot.
    for ends in [&(|d: &mut Desktop| { d.handle(Event::Key(Key::Notifications), &mut System); }) as &dyn Fn(&mut Desktop), &|d| d.layers_ok = false, &|d| d.lock("test", &mut System)] {
        let (mut d, mut now) = (moving(), 1000);
        d.layers_ok = true;
        d.ensure_open(App::Files, &mut System);
        for _ in 0..4 { d.render(); d.take_damage(); now += 16; d.tick(now, &mut System); }
        assert!(d.layer().is_some());
        ends(&mut d);
        d.render();
        assert!(d.layer().is_none());
        frames(&mut d, &mut now);
    }
}

/// A dragged window is on a layer, too: what is painted for it once holds for all of the way.
#[test]
fn a_dragged_window_is_painted_once() {
    let (mut gpu, mut cpu) = (moving(), moving());
    gpu.layers_ok = true;
    let mut grab = (0, 0);
    for d in [&mut gpu, &mut cpu] {
        d.set_effect("windows", false);
        d.ensure_open(App::Terminal, &mut System);
        d.render();
        let r = d.wins[0].r;
        grab = (r.x as i32 + r.w as i32 / 2, r.y as i32 + 10);
        d.handle(Event::Pointer { x: grab.0, y: grab.1 }, &mut System);
        d.handle(Event::Button(true), &mut System);
    }
    let mut pictures = std::collections::HashSet::new();
    for k in 0..14 {
        for d in [&mut gpu, &mut cpu] {
            // (Not near the bar or the shelf: there it is back in the desktop layer, below them.)
            d.handle(Event::Pointer { x: grab.0 + 20 * k, y: grab.1 + 60 + 5 * k }, &mut System);
            d.render();
        }
        let told = gpu.take_damage();
        cpu.take_damage();
        assert!(k < 1 || told.is_empty(), "step {k}: {told:?}");
        if let Some((l, _)) = gpu.layer() { pictures.insert(l.seq); }
        let (a, b) = (on_the_screen(&gpu), on_the_screen(&cpu));
        let off = (0..b.len()).filter(|&i| [0, 8, 16].iter().any(|s| (a[i] >> s & 255).abs_diff(b[i] >> s & 255) > 4)).count();
        assert_eq!(off, 0, "step {k}");
    }
    assert_eq!(pictures.len(), 1);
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

/// A tick that comes before the first frame is drawn (which may take long) takes nothing from the way.
#[test]
fn a_slow_first_frame_shortens_nothing() {
    for layers in [false, true] {
        let mut d = moving();
        d.layers_ok = layers;
        d.ensure_open(App::Files, &mut System);
        d.tick(1016, &mut System);
        d.render();
        d.take_damage();
        let mut now = 1300;
        d.tick(now, &mut System);
        assert!(frames(&mut d, &mut now).len() > 8, "layers: {layers}");
    }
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
    // To save power nothing moves, unless the person said that it should.
    let power = |d: &mut Desktop, saver: bool| { d.set_machine(aurora_gfx::provider::Machine { saver, ..Default::default() }); d.render(); d.take_damage(); };
    power(&mut d, true);
    assert_eq!(steps(&mut d), 2);
    d.set_effect("windows", true);
    assert!(steps(&mut d) > 12);
    d.set_effect("all", true);
    power(&mut d, false);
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

/// What shows over the windows appears and goes in steps, from the picture before to the one after, and what it is is there at once.
#[test]
fn panels_come_and_go_softly() {
    for rtl in [false, true] {
        let (mut d, mut still) = (moving(), moving());
        let (mut now, mut there) = (1000, 1000);
        for (d, on, t) in [(&mut d, true, &mut now), (&mut still, false, &mut there)] {
            d.locale.rtl = rtl;
            d.set_effect("windows", on);
            d.ensure_open(App::Files, &mut System);
            frames(d, t);
        }
        let mut both = |what: &str, act: &dyn Fn(&mut Desktop), least: usize| {
            let from = d.back().px.clone();
            act(&mut d);
            act(&mut still);
            let (a, b) = (frames(&mut d, &mut now), frames(&mut still, &mut there));
            assert!(a.last() == b.last(), "{what}: not the same in the end");
            assert!(a.len() >= least && a.len() <= 16, "{what}: {} frames", a.len());
            // Each frame is nearer to the last one than the one before it, wherever they differ.
            let end = a.last().unwrap();
            let far = |f: &[u32]| f.iter().zip(end).map(|(x, y)| [0, 8, 16].iter().map(|s| u64::from((x >> s & 255).abs_diff(y >> s & 255))).sum::<u64>()).sum::<u64>();
            let mut last = far(&from);
            assert!(last > 0, "{what}: nothing changed");
            for f in &a { let n = far(f); assert!(n <= last, "{what}: a step back"); last = n; }
        };
        let key = |k: Key| move |d: &mut Desktop| { d.handle(Event::Key(k), &mut System); };
        both("a menu", &key(Key::FocusMenus), 4);
        both("no menu", &key(Key::Escape), 5);
        both("find", &key(Key::ToggleFind), 5);
        both("no find", &key(Key::Escape), 5);
        both("the notifications", &key(Key::Notifications), 5);
        both("no notifications", &key(Key::Notifications), 5);
        both("dark", &|d: &mut Desktop| d.set_theme(true), 6);
        both("light", &|d: &mut Desktop| d.set_theme(false), 6);
        both("another desktop", &key(Key::Desk(aurora_gfx::desktop::desks::To::Next)), 6);
        let said = |w: &str| d.trace.iter().any(|t| t.starts_with(w));
        for w in ["desk: a menu appeared in ", "desk: a menu went in ", "desk: find appeared in ", "desk: light and dark appeared in "] { assert!(said(w), "{w}: {:?}", d.trace); }
    }
}

/// One menu closes and another panel opens somewhere else before the first has faded: every pixel of both is handed over.
#[test]
fn one_panel_after_another_leaves_nothing() {
    let mut d = moving();
    let mut now = 1000;
    d.ensure_open(App::Terminal, &mut System);
    frames(&mut d, &mut now);
    for round in 0..3 {
        for k in [Key::FocusMenus, Key::Escape, Key::ContextMenu, Key::Escape, Key::FocusMenus, Key::Right, Key::Escape, Key::ToggleFind, Key::ToggleFind, Key::Notifications, Key::Notifications] {
            let before = d.back().px.clone();
            d.handle(Event::Key(k), &mut System);
            d.render();
            let told = d.take_damage();
            let after = &d.back().px;
            let missed = (0..after.len()).filter(|&i| before[i] != after[i] && !told.iter().any(|r| (r.x0..r.x1).contains(&((i % 1280) as u32)) && (r.y0..r.y1).contains(&((i / 1280) as u32)))).count();
            assert_eq!(missed, 0, "{k:?} in round {round}");
            // (Without a tick in between in the first round.)
            now += 16 * round;
            if round > 0 { d.tick(now, &mut System); }
        }
    }
    let end = frames(&mut d, &mut now).pop().unwrap();
    d.set_effect("windows", false);
    assert!(end == frames(&mut d, &mut now).pop().unwrap());
}

/// Questions that give rights are there whole at once, and nothing of one person's screen shows in the first picture of the next one's.
#[test]
fn questions_and_people_do_not_fade() {
    use aurora_gfx::provider::PromptReq;
    let mut p = Someone { who: "alice", question: None };
    let mut d = moving();
    let mut now = 1000;
    let mut show = |d: &mut Desktop, p: &mut Someone| {
        now += 500;
        d.tick(now, p);
        d.render();
        d.take_damage();
        let first = d.back().px.clone();
        for _ in 0..30 { now += 16; d.tick(now, p); d.render(); d.take_damage(); }
        (first, d.back().px.clone())
    };
    // A menu is on its way when the question comes: both are there at once.
    d.user = "alice".into();
    show(&mut d, &mut p);
    d.handle(Event::Key(Key::FocusMenus), &mut p);
    d.render();
    d.take_damage();
    let menu = d.back().px.clone();
    p.question = Some(PromptReq { app: "paint".into(), perm: 1, what: "/home/alice/x".into() });
    let (first, last) = show(&mut d, &mut p);
    assert!(d.a11y_tree().children.iter().any(|n| n.name.starts_with("paint asks")) && menu != last);
    assert!(first == last, "the question fades");
    p.question = None;
    d.handle(Event::Key(Key::Escape), &mut p);
    show(&mut d, &mut p);
    // Another person's screen, after the sign-in screen and straight from the Terminal: nothing is left of the panel of the
    // one before. (The greeting at the top comes down on its own.)
    let below = 1280 * 200;
    for locked in [true, false] {
        d.handle(Event::Key(Key::ToggleFind), &mut p);
        let (_, find) = show(&mut d, &mut p);
        p.who = if p.who == "bob" { "carol" } else { "bob" };
        if locked {
            d.lock("away", &mut p);
            let (first, last) = show(&mut d, &mut p);
            assert!(first == last, "the sign-in screen shows what was there");
        }
        d.resume(&mut p, 60_000, true);
        d.set_effect("windows", true);
        let (first, last) = show(&mut d, &mut p);
        assert!(find[below..] != last[below..] && first[below..] == last[below..], "what was there shows to the next person (locked: {locked})");
    }
}

struct Someone { who: &'static str, question: Option<aurora_gfx::provider::PromptReq> }
impl aurora_gfx::provider::Provider for Someone {
    fn user_name(&self) -> String { self.who.into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { format!("/home/{}", self.who) }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, _: &str) -> Result<Vec<aurora_gfx::provider::Item>, String> {
        Ok(vec![aurora_gfx::provider::Item { name: "letter.txt".into(), folder: false, public: false, size: 5000, encrypted: true, system: false, changed: 0 }])
    }
    fn glance(&mut self, _: &str, _: u32, _: u32) -> Result<aurora_gfx::provider::Glance, String> { Ok(aurora_gfx::provider::Glance::Text("Dear Ada,\nall is well.\n".repeat(30))) }
    fn read_text(&mut self, _: &str) -> Result<String, String> { Err("none".into()) }
    fn is_dir(&mut self, _: &str) -> Option<bool> { None }
    fn search(&mut self, _: &str, _: usize) -> Vec<aurora_gfx::provider::Found> { Vec::new() }
    fn run(&mut self, _: &str) -> aurora_gfx::provider::Run { Default::default() }
    fn pending_prompt(&mut self) -> Option<aurora_gfx::provider::PromptReq> { self.question.clone() }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
}

/// Panels come a short way to their place: from the bar and from above, the quick look from below. What shows of one on its way is what will be
/// there, moved, and all around it is as it was. With scales, and with everything laid out from the right.
#[test]
fn panels_come_to_their_place() {
    for (scale, rtl) in [(100, false), (100, true), (150, false)] {
        let s = Scale::from_percent(scale).unwrap();
        let mut p = Someone { who: "alice", question: None };
        let mut d = begun(Desktop::on_screen_of(s.px(1280), s.px(800), Some(s), fonts(), &mut p, Vec::new(), "08:30".into()));
        d.locale.rtl = rtl;
        let mut now = 1000;
        d.ensure_open(App::Files, &mut p);
        d.handle(Event::Key(Key::Down), &mut p);
        frames(&mut d, &mut now);
        for (what, key, up) in [("the notifications", Key::Notifications, true), ("find", Key::ToggleFind, true), ("the quick look", Key::Char(' '), false)] {
            let before = d.back().px.clone();
            d.handle(Event::Key(key), &mut p);
            let all = frames(&mut d, &mut now);
            let (end, wide) = (all.last().unwrap(), d.back().pw);
            // The rows in which much changes (not only a sign on the bar or the shelf), and the columns that do in most of them.
            let rows: Vec<usize> = (0..end.len() / wide).filter(|y| before[y * wide..][..wide].iter().zip(&end[y * wide..]).filter(|(a, b)| a != b).count() > wide / 6).collect();
            assert!(!rows.is_empty(), "{what} at {scale}, {rtl}: {:?}", d.trace);
            let (top, low) = (rows[0], *rows.last().unwrap());
            let across: Vec<usize> = (0..wide).filter(|x| (top..low).filter(|y| before[y * wide + x] != end[y * wide + x]).count() * 10 > (low - top) * 8).collect();
            assert!(!across.is_empty(), "{what} at {scale}, {rtl}: rows {top} to {low}");
            let (left, right) = (across[0] + 24, *across.last().unwrap() - 24);
            // How far `f` is from its end when that is moved up by `n`.
            let far = |f: &[u32], n: i32| {
                let (mut sum, mut of) = (0u64, 0u64);
                for y in (top + (low - top) / 4)..(top + (low - top) * 3 / 4) {
                    for x in (left..right).step_by(3) {
                        let (a, b) = (f[y * wide + x], end[(y as i32 + n) as usize * wide + x]);
                        sum += [0, 8, 16].iter().map(|s| u64::from((a >> s & 255).abs_diff(b >> s & 255))).sum::<u64>();
                        of += 3;
                    }
                }
                sum as f32 / of as f32
            };
            let most = 16 * scale as i32 / 100;
            let mut ways = Vec::new();
            // (The first ones still show some of what was there.)
            for f in &all[6..] {
                let n = (-most..=most).min_by(|a, b| far(f, *a).total_cmp(&far(f, *b))).unwrap();
                assert!(far(f, n) < 1.5, "{what} at {scale}: {} at {n}", far(f, n));
                ways.push(if up { n } else { -n });
            }
            assert!(ways[0] > 0 && *ways.last().unwrap() == 0 && ways.windows(2).all(|w| w[1] <= w[0]), "{what} at {scale}: {ways:?}");
            // Beside it nothing moves.
            let touched: Vec<usize> = (0..wide).filter(|x| (top..=low).any(|y| before[y * wide + x] != end[y * wide + x])).collect();
            // (The outermost columns of its shadow are a shade of one level: they may show only where it was on its way.)
            let columns = touched[0].saturating_sub(4)..=touched.last().unwrap() + 4;
            for f in &all { assert!(f.iter().zip(&before).zip(end).enumerate().all(|(i, ((f, b), e))| f == b || b != e || columns.contains(&(i % wide))), "{what} at {scale}, {rtl}"); }
            d.handle(Event::Key(Key::Escape), &mut p);
            frames(&mut d, &mut now);
            assert!(*d.back().px == before, "{what}: something is left");
        }
    }
}

/// The knob of a switch slides when it is turned, and only the switch is drawn again on the screen meanwhile. Turned back on its way it goes back
/// from there. The switch of another page, though it is in the same place, is there at once; and so is every one where nothing moves.
#[test]
fn switches_slide() {
    use aurora_gfx::sysui;
    for (scale, rtl) in [(100, false), (100, true), (150, false)] {
        let s = Scale::from_percent(scale).unwrap();
        let mut p = Someone { who: "alice", question: None };
        let mut d = begun(Desktop::on_screen_of(s.px(1280), s.px(800), Some(s), fonts(), &mut p, Vec::new(), "08:30".into()));
        d.locale.rtl = rtl;
        let mut now = 1000;
        d.ensure_open(App::Settings, &mut p);
        let r = d.wins.last().unwrap().r;
        let page = sysui::settings_page(r);
        // A point of the window, where it is on the screen.
        let at = |x: f32, y: f32| (if rtl { r.x + r.w - (x - r.x) } else { x }, y);
        let press = |d: &mut Desktop, p: &mut Someone, (x, y): (f32, f32)| { d.handle(Event::Pointer { x: x as i32, y: y as i32 }, p); d.handle(Event::Button(true), p); d.handle(Event::Button(false), p); };
        let tab = sysui::settings_tab(r.w, 2);
        press(&mut d, &mut p, at(r.x + tab.x + 20.0, r.y + tab.y + tab.h * 0.5));
        let q = sysui::again_rect(page.w);
        let there = at(page.x + q.x + q.w - 39.0, page.y + q.y + 23.0);
        // (The pointer is beside it, so that it covers nothing.)
        let row = at(page.x + q.x + 30.0, page.y + q.y + 23.0);
        press(&mut d, &mut p, row);
        frames(&mut d, &mut now);
        let wide = d.back().pw;
        // The switch, in pixels, and where its knob is: the middle of what is white in its middle row, as a part of the way.
        let px = |v: f32| s.px(v as usize) as usize;
        let (x0, x1, mid) = (px(there.0 - 23.0), px(there.0 + 23.0), px(there.1));
        let knob = |f: &[u32]| {
            let white: Vec<usize> = (x0..x1).filter(|x| [0, 8, 16].iter().all(|s| f[mid * wide + x] >> s & 255 > 250)).collect();
            assert!(white.len() > px(14.0), "{} pixels of a knob", white.len());
            let m = (white[0] + white[white.len() - 1]) as f32 * 0.5;
            let part = (m - x0 as f32 - px(12.0) as f32) / (px(22.0) as f32);
            if rtl { 1.0 - part } else { part }
        };
        let rest = d.back().px.clone();
        let from = knob(&rest).round();
        let turn = |d: &mut Desktop, p: &mut Someone, now: &mut u64| { press(d, p, row); frames(d, now) };
        let all = turn(&mut d, &mut p, &mut now);
        let ways: Vec<f32> = all.iter().map(|f| (knob(f) - from).abs()).collect();
        assert!((10..18).contains(&all.len()) && ways[0] < 0.3 && ways[ways.len() - 1] > 0.95 && ways.windows(2).all(|w| w[1] >= w[0] - 0.03), "{scale}, {rtl}: {ways:?}");
        // The first picture has the light on the row, too; after that nothing but the switch changes.
        for w in all.windows(2) {
            let off = (0..w[0].len()).filter(|&i| w[0][i] != w[1][i]).find(|i| !(x0 - 2..x1 + 3).contains(&(i % wide)) || (i / wide).abs_diff(mid) > px(14.0));
            assert_eq!(off.map(|i| (i % wide, i / wide)), None, "{scale}, {rtl}");
        }
        assert!(d.trace.iter().any(|l| l.starts_with("settings: a switch turned in ")), "{:?}", d.trace);
        // Back, and on its way back again.
        press(&mut d, &mut p, row);
        d.render();
        for _ in 0..3 { now += 16; d.tick(now, &mut p); d.render(); }
        let half = (knob(&d.back().px) - from).abs();
        assert!(half > 0.1 && half < 0.9, "{half}");
        let all = turn(&mut d, &mut p, &mut now);
        let first = (knob(&all[0]) - from).abs();
        assert!((first - half).abs() < 0.3 && (knob(all.last().unwrap()) - from).abs() > 0.95, "{first} after {half}");
        // Another page has a switch near there, too, and nothing of it slides; nor does anything where windows do not move.
        press(&mut d, &mut p, at(r.x + tab.x + 20.0, r.y + sysui::settings_tab(r.w, 4).y + 10.0));
        assert_eq!(frames(&mut d, &mut now).len(), 1, "{scale}, {rtl}");
        press(&mut d, &mut p, at(r.x + tab.x + 20.0, r.y + tab.y + tab.h * 0.5));
        frames(&mut d, &mut now);
        d.set_effect("windows", false);
        assert_eq!(turn(&mut d, &mut p, &mut now).len(), 1, "{scale}, {rtl}");
    }
}
