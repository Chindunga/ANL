//! How the desktop looks: what a person chooses is kept and comes back, and a picture of their own is only theirs.
mod common;
use aurora_gfx::provider::{Effect, Found, Item, Provider, Run};
use aurora_gfx::theme::OWN_WALL;
use aurora_gfx::{sysui, App, Desktop, Event, Key};
use std::collections::BTreeMap;

/// Two people with what they keep, and the pictures that were asked for.
#[derive(Default)]
struct Sys { who: &'static str, kept: BTreeMap<(&'static str, String), String>, asked: Vec<(String, u32, u32)>, refuse: Option<&'static str> }
impl Provider for Sys {
    fn user_name(&self) -> String { self.who.into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { format!("/home/{}", self.who) }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, path: &str) -> Result<Vec<Item>, String> {
        let it = |name: &str| Item { name: name.into(), folder: false, public: false, size: 7, encrypted: false, system: false, changed: 0 };
        if path == "/home/alice/Pictures" { return Ok(vec![it("sea.jpg"), it("words.txt")]); }
        if path == "/home/bob/Pictures" { return Err("no such folder".into()); }
        Ok(Vec::new())
    }
    fn read_text(&mut self, p: &str) -> Result<String, String> {
        if !p.ends_with("/.aura-prefs") { return Err("no".into()); }
        Ok(self.kept.iter().filter(|(k, _)| k.0 == self.who).map(|(k, v)| format!("{} {v}\n", k.1)).collect())
    }
    fn is_dir(&mut self, _: &str) -> Option<bool> { None }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, _: &str) -> Run { Run::default() }
    fn backdrop(&mut self, path: &str, w: u32, h: u32) -> Result<(), String> {
        self.asked.push((path.into(), w, h));
        self.refuse.map_or(Ok(()), |e| Err(e.into()))
    }
    fn keep(&mut self, key: &str, value: &str) -> Result<(), String> { self.kept.insert((self.who, key.into()), value.into()); Ok(()) }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
}

struct T { d: Desktop, p: Sys }
impl T {
    fn new() -> T { T::with(common::desktop()) }
    /// On a screen of so many pixels, as the system starts there.
    fn on(w: usize, h: usize) -> T {
        T::with(Desktop::on_screen_of(w, h, None, common::fonts(), &mut Sys { who: "alice", ..Sys::default() }, Vec::new(), "08:30".into()))
    }
    fn with(d: Desktop) -> T {
        let mut t = T { d, p: Sys { who: "alice", ..Sys::default() } };
        while let Some(a) = t.d.focused() { t.d.close(a); }
        t.d.tick(1_000, &mut t.p);
        t.d.render();
        t.d.set_verify(true);
        t
    }
    fn draw(&mut self) {
        self.d.render();
        self.d.take_damage();
        let bad: Vec<&String> = self.d.trace.iter().filter(|t| t.contains("changed outside")).collect();
        assert!(bad.is_empty(), "{bad:?}");
    }
    fn key(&mut self, k: Key) { self.d.handle(Event::Key(k), &mut self.p); self.draw(); }
    fn click(&mut self, x: f32, y: f32) {
        for e in [Event::Pointer { x: x as i32, y: y as i32 }, Event::Button(true), Event::Button(false)] { self.d.handle(e, &mut self.p); self.draw(); }
    }
    /// Opens the page. What is on it counts from what this returns.
    fn page(&mut self) -> aurora_gfx::desktop::Rect {
        self.d.ensure_open(App::Settings, &mut self.p);
        let r = self.d.wins.iter().find(|w| w.app == App::Settings).unwrap().r;
        let t = sysui::settings_tab(r.w, 2);
        self.click(r.x + t.x + 10.0, r.y + t.y + 10.0);
        assert_eq!(self.d.settings.page, 2);
        sysui::settings_page(r)
    }
    fn press(&mut self, r: aurora_gfx::desktop::Rect) { let p = self.page(); self.click(p.x + r.x + r.w / 2.0, p.y + r.y + r.h / 2.0); }
    fn wall(&mut self, i: usize) { let w = self.page().w; self.press(sysui::wall_rect(w, i)); }
    fn kept(&self, key: &str) -> Option<&str> { self.p.kept.get(&(self.p.who, key.to_string())).map(|s| s.as_str()) }
    /// Another person at the sign-in screen, or the same again.
    fn sign_in(&mut self, who: &'static str) {
        self.d.lock("away", &mut self.p);
        self.draw();
        self.p.who = who;
        self.d.resume(&mut self.p, 2_000, false);
        while let Some(a) = self.d.focused() { self.d.close(a); }
        self.d.tick(20_000, &mut self.p);
        self.draw();
    }
    /// The picture is there: all of it this colour.
    fn comes(&mut self, px: u32) { let v = vec![px; 1280 * 800]; self.d.backdrop(Ok((&v, 1280, 800)), &mut self.p); self.draw(); }
    fn look(&self) -> (usize, Option<usize>, bool) { (self.d.settings.look.wall, self.d.settings.look.accent, self.d.dark) }
    /// A pixel where nothing but the wallpaper is.
    fn behind(&self) -> u32 { self.d.back().px[600 * self.d.back().w + 30] }
}

#[test]
fn choices_come_back_for_the_person_who_made_them() {
    let mut t = T::new();
    let first = t.look();
    t.press(sysui::mode_rect(1));
    t.wall(2);
    t.press(sysui::swatch_rect(3));
    assert_eq!((t.kept("mode"), t.kept("wallpaper"), t.kept("accent")), (Some("dark"), Some("dusk"), Some("lime")));
    let alices = t.look();
    assert_eq!(alices, (2, Some(2), true));
    // Another person starts as the system does; the first finds everything again.
    t.sign_in("bob");
    assert_eq!(t.look(), first);
    // By keyboard: the rows are mode, size, wallpaper and accent.
    t.page();
    t.key(Key::Down); t.key(Key::Down); t.key(Key::Right);
    assert_eq!((t.kept("wallpaper"), t.kept("mode")), (Some("bloom"), None));
    t.key(Key::Left); t.key(Key::Left);
    assert_eq!(t.kept("wallpaper"), Some("dusk"), "no picture of one's own yet: round to the last");
    t.key(Key::Down); t.key(Key::Left);
    assert_eq!(t.kept("accent"), Some("magenta"));
    t.key(Key::Right);
    assert_eq!(t.kept("accent"), Some("auto"));
    t.sign_in("alice");
    assert_eq!(t.look(), alices);
    // A file with nonsense in it changes nothing.
    for (k, v) in [("mode", "blue"), ("wallpaper", "sand"), ("accent", "7"), ("picture", "x.png")] { t.p.kept.insert(("carol", k.into()), v.into()); }
    t.sign_in("carol");
    assert_eq!(t.look(), first);
    // From the shell, which kept it already.
    let before = t.p.kept.clone();
    let say = |k: &str, v: &str| Effect::Look(k.into(), v.into());
    t.d.shell_effects(vec![say("mode", "dark"), say("accent", "teal"), say("wallpaper", "bloom")], &mut t.p);
    assert_eq!((t.look(), t.p.kept == before), ((1, Some(3), true), true));
    t.d.shell_effects(vec![say("wallpaper", "own")], &mut t.p);
    assert!(t.look().0 == 1 && t.p.asked.is_empty(), "none was chosen");
}

/// How Files shows folders is each person's own.
#[test]
fn files_shows_folders_as_the_person_wants() {
    let mut t = T::new();
    let view = |t: &T| t.d.files.view.text();
    assert_eq!(view(&t), "name");
    t.p.kept.insert(("alice", "files".into()), "size down rows".into());
    for (who, is) in [("bob", "name"), ("alice", "size down rows")] {
        t.sign_in(who);
        assert_eq!(view(&t), is, "{who}");
    }
    for (v, good) in [("name", true), ("changed rows", true), ("size down rows", true), ("rows size", false), ("size up", false), ("", false), ("name name", false)] { assert_eq!(aurora_gfx::desktop::look::known("files", v), good, "{v}"); }
}

#[test]
fn a_picture_of_ones_own() {
    let mut t = T::new();
    let plain = t.behind();
    // The fourth place in Settings leads to the pictures; there the menu has it, for pictures only.
    t.wall(OWN_WALL);
    assert_eq!((t.d.focused(), t.d.files.path.as_str()), (Some(App::Files), "/home/alice/Pictures"));
    let offers = |t: &mut T, i: usize| { t.d.files.choose(Some(i)); t.key(Key::ContextMenu); let at = t.d.menu.as_ref().unwrap().items.iter().position(|i| i.text == "Use as Wallpaper"); t.key(Key::Escape); at };
    assert!(offers(&mut t, 1).is_none());
    assert!(offers(&mut t, 0).is_some());
    let choose = |t: &mut T| {
        t.d.files.choose(Some(0));
        t.key(Key::ContextMenu);
        let r = { let m = t.d.menu.as_ref().unwrap(); m.row(m.items.iter().position(|i| i.text == "Use as Wallpaper").unwrap()) };
        t.click(r.x + 20.0, r.y + r.h / 2.0);
    };
    // Refused at once, or later: said, and nothing changes.
    t.p.refuse = Some("it is marked secret");
    choose(&mut t);
    assert!(t.d.toast.as_ref().unwrap().body.contains("sea.jpg: it is marked secret"));
    t.p.refuse = None;
    choose(&mut t);
    t.d.backdrop(Err("it is damaged".into()), &mut t.p);
    assert!(t.d.toast.as_ref().unwrap().body.contains("sea.jpg: it is damaged"));
    assert!(t.look().0 == 0 && t.kept("wallpaper").is_none() && t.kept("picture").is_none());
    // One that nobody waits for is not shown.
    t.comes(0x112233);
    assert_eq!(t.look().0, 0);
    choose(&mut t);
    assert_eq!(t.p.asked.last(), Some(&("/home/alice/Pictures/sea.jpg".to_string(), 1280, 800)));
    t.comes(0x204060);
    t.d.close(App::Files); t.d.close(App::Settings);
    t.draw();
    assert_eq!((t.look().0, t.behind(), t.kept("wallpaper"), t.kept("picture")), (OWN_WALL, 0x204060, Some("own"), Some("/home/alice/Pictures/sea.jpg")));
    // It covers a second display too, whatever its size.
    t.d.set_extended(1024, 768, aurora_gfx::compositor::Side::Right);
    t.draw();
    let back = t.d.back();
    assert_eq!(back.px[600 * back.w + 1280 + 500], 0x204060);
    t.d.set_extended(0, 0, aurora_gfx::compositor::Side::Right);
    // The sign-in screen does not have it, and the next person neither.
    t.d.lock("away", &mut t.p);
    t.draw();
    let locked = t.d.back().px.clone();
    let mut other = T::new();
    other.d.set_look(0, Some(2)); t.d.set_look(OWN_WALL, Some(2));
    other.d.lock("away", &mut other.p); other.draw(); t.draw();
    let same = t.d.back().px.iter().zip(&other.d.back().px).filter(|(a, b)| a == b).count();
    assert!(same > 1280 * 800 * 9 / 10 && locked.iter().filter(|p| **p == 0x204060).count() < 100, "{same}");
    t.sign_in("bob");
    assert_eq!((t.look().0, t.behind()), (0, plain));
    assert!(t.d.settings.look.own.is_empty() && t.d.settings.look.own_thumb.is_none());
    // Back again it is asked for; until it comes, and if it is gone, the first wallpaper shows.
    let n = t.p.asked.len();
    t.sign_in("alice");
    assert_eq!((t.p.asked.len(), t.behind()), (n + 1, plain));
    t.d.backdrop(Err("no such file or folder".into()), &mut t.p);
    assert!(t.kept("wallpaper") == Some("own") && t.look().0 == 0 && t.d.toast.as_ref().unwrap().body.contains("no such file"));
    // Settings has it, by click and by key, beside the others: also in a narrow window.
    for w in [664.0, 500.0, 360.0] { let r = sysui::wall_rect(w, OWN_WALL); assert!(r.x + r.w <= w && r.w > 30.0 && r.x >= sysui::wall_rect(w, 2).x + sysui::wall_rect(w, 2).w); }
    t.wall(OWN_WALL);
    t.comes(0x808080);
    assert_eq!(t.look().0, OWN_WALL);
    assert!(t.d.a11y_tree().lines().iter().any(|l| l.contains("Your picture")));
    t.page();
    t.key(Key::Down); t.key(Key::Down);
    t.key(Key::Right);
    assert_eq!((t.look().0, t.kept("wallpaper"), t.kept("picture")), (0, Some("borealis"), Some("/home/alice/Pictures/sea.jpg")));
    t.key(Key::Left);
    // Another choice while it is being read: that one stays.
    t.key(Key::Right);
    t.comes(0x808080);
    assert_eq!((t.look().0, t.kept("wallpaper")), (1, Some("bloom")));
    // Signed in again with it already there, it is not read again.
    t.key(Key::Right); t.key(Key::Right);
    t.comes(0x808080);
    let n = t.p.asked.len();
    t.sign_in("alice");
    assert_eq!((t.p.asked.len(), t.look().0), (n, OWN_WALL));
    // Somebody without a folder for pictures.
    t.sign_in("bob");
    t.wall(OWN_WALL);
    assert_eq!(t.d.files.path, "/home/bob");
}

#[test]
fn made_to_fit() {
    use aurora_gfx::{chrome::fit, Canvas};
    let mut c = Canvas::new(300, 200, 0);
    for y in 0..200 { for x in 0..300 { c.px[y * 300 + x] = ((x as u32 * 255 / 299) << 16) | (y as u32 * 255 / 199) << 8 | 7; } }
    assert_eq!(fit(&c, 300, 200, aurora_gfx::scale::Scale::ONE).px, c.px);
    // Its middle stays in the middle, and what is cut off is the same on both sides.
    for (w, h) in [(100, 100), (600, 400), (200, 500), (1, 1), (333, 7)] {
        let f = fit(&c, w, h, aurora_gfx::scale::Scale::ONE);
        let (a, z) = (f.px[0], f.px[w * h - 1]);
        for s in [16, 8] { assert!(((a >> s & 255) + (z >> s & 255)).abs_diff(255) <= 6, "{w}x{h} {a:06x} {z:06x}"); }
        assert!(f.px.iter().all(|p| p & 0xFF == 7));
    }
}

#[test]
fn how_large_everything_is() {
    let mut t = T::on(2560, 1600);
    let now = |t: &T| (t.d.scale().percent(), t.d.w, t.d.h);
    assert_eq!(now(&t), (150, 1707, 1067), "small pixels: larger by itself");
    // Larger and smaller in Settings; what is after the largest is what suits the screen again.
    let size = |t: &mut T, larger: bool| { let p = t.page(); let r = sysui::scale_rect(p.w); t.click(p.x + if larger { r.x + r.w - 10.0 } else { r.x + 10.0 }, p.y + r.y + 10.0); };
    size(&mut t, true);
    assert_eq!((now(&t), t.kept("scale")), ((100, 2560, 1600), Some("100")));
    size(&mut t, false);
    assert_eq!((now(&t).0, t.kept("scale")), (150, Some("auto")));
    size(&mut t, false);
    assert_eq!((now(&t), t.kept("scale")), ((250, 1024, 640), Some("250")), "300 % would leave too little");
    // By keyboard, on the row that was clicked.
    t.page();
    for (k, p) in [(Key::Right, "auto"), (Key::Right, "100"), (Key::Right, "125")] { t.key(k); assert_eq!(t.kept("scale"), Some(p)); }
    assert!(t.d.a11y_tree().lines().iter().any(|l| l.contains("Size of text and windows") && l.contains("125%")));
    // It is hers: another person has what suits the screen, and she finds it again.
    t.sign_in("bob");
    assert_eq!((now(&t).0, t.kept("scale")), (150, None));
    t.sign_in("alice");
    assert_eq!(now(&t), (125, 2048, 1280));
    // From the shell, which keeps it: more than there is room for, nonsense, and only the question.
    let say = |t: &mut T, v: &str| { t.d.shell_effects(vec![Effect::Look("scale".into(), v.into())], &mut t.p); t.draw(); };
    say(&mut t, "300");
    assert_eq!(now(&t).0, 250);
    assert!(t.d.trace.iter().any(|l| l == "display: scale 250% (no room for 300%), 1024x640 points on 2560x1600 pixels"));
    say(&mut t, "");
    assert_eq!(now(&t).0, 250);
    say(&mut t, "auto");
    assert_eq!(now(&t).0, 150);
    for (v, good) in [("auto", true), ("100", true), ("175", true), ("130", false), ("", false), ("big", false)] { assert_eq!(aurora_gfx::desktop::look::known("scale", v), good, "{v}"); }
    // A screen with room for nothing else says what it has, whatever is asked.
    let mut small = T::on(1024, 768);
    size(&mut small, true);
    assert_eq!((now(&small).0, small.kept("scale")), (100, Some("100")));
    say(&mut small, "200");
    assert_eq!(now(&small).0, 100);
}

/// Twice the pixels show the same desktop: with four of them made one again, hardly anything is different.
#[test]
fn twice_the_pixels_show_the_same() {
    use aurora_gfx::scale::Scale;
    let at = |k: usize| {
        let mut p = Sys { who: "alice", ..Sys::default() };
        let mut d = Desktop::on_screen_of(1280 * k, 800 * k, Scale::from_percent(100 * k as u32), common::fonts(), &mut p, vec!["a line".into(), "another".into()], "08:30".into());
        d.ensure_open(App::Settings, &mut p);
        d.set_look(1, None);
        d.render();
        d
    };
    let (one, two) = (at(1), at(2));
    let (a, b) = (one.back(), two.back());
    assert_eq!((a.w, a.h, b.w, b.h, b.pw, b.ph), (1280, 800, 1280, 800, 2560, 1600));
    let (mut sum, mut far) = (0u64, 0);
    for y in 0..800 { for x in 0..1280 {
        let four = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(i, j)| b.px[(2 * y + j) * 2560 + 2 * x + i]);
        let off: i32 = [16, 8, 0].iter().map(|s| (four.iter().map(|c| (c >> s & 255) as i32).sum::<i32>() / 4 - (a.px[y * 1280 + x] >> s & 255) as i32).abs()).max().unwrap();
        sum += off as u64;
        far += u32::from(off > 48);
    } }
    println!("mean {:.2}, {} pixels far off", sum as f64 / 1_024_000.0, far);
    assert!(sum < 2 * 1_024_000 && far < 10_000, "mean {:.2}, {} pixels far off", sum as f64 / 1_024_000.0, far);
}

/// Every output begins and ends where a point does, and the pointer reaches every pixel of the screen.
#[test]
fn outputs_and_the_pointer_with_other_scales() {
    use aurora_gfx::{compositor::Side, desktop::Out};
    let mut t = T::on(3840, 2160);
    assert_eq!(t.d.scale().percent(), 200);
    let out = |w, h| Out { w, h, side: Side::Right, of: 0, id: 2, along: 0 };
    for (w, h, percent) in [(1920, 1080, 200), (1366, 768, 200), (1365, 768, 150), (1280, 720, 200), (1367, 769, 100)] {
        t.d.set_outputs(&[out(w, h)]).unwrap();
        t.draw();
        assert_eq!((t.d.scale().percent(), t.d.back().pw, t.d.back().ph), (percent, 3840 + w, 2160), "{w}x{h}");
    }
    t.d.set_outputs(&[]).unwrap();
    for percent in [100, 125, 150, 175, 200, 300] {
        t.d.set_scale(Some(percent));
        t.draw();
        for i in 0..60 {
            let (x, y) = (i * 65, i * 36 + i % 7);
            let (px, py) = t.d.cursor_from_px(x, y);
            t.d.handle(Event::Pointer { x: px, y: py }, &mut t.p);
            assert_eq!(t.d.cursor_px(), (x, y), "{percent}%");
        }
        let at = t.d.cursor_from_px(3839, 2159);
        t.d.handle(Event::Pointer { x: at.0, y: at.1 }, &mut t.p);
        assert_eq!(t.d.cursor_px(), (3839, 2159), "{percent}%: the last pixel");
    }
}
