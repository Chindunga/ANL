//! Several desktops: what shows on each, taking a window along, and what brings a window to the front goes to where it is.
use aurora_gfx::desktop::{desks::To, Rect};
use aurora_gfx::{App, Desktop, Event, Key};
mod common;
#[path = "common/full.rs"]
mod full;
use full::Full;

struct T { d: Desktop, p: Full, now: u64 }
impl T {
    fn new() -> T {
        let mut t = T { d: common::desktop(), p: Full::default(), now: 100_000 };
        while let Some(a) = t.d.focused() { t.d.close(a); }
        t.d.tick(t.now, &mut t.p);
        t.d.render();
        t.d.set_verify(true);
        t
    }
    fn ev(&mut self, e: Event) {
        self.d.handle(e, &mut self.p);
        self.drawn();
    }
    fn drawn(&mut self) {
        self.d.render();
        self.d.take_damage();
        let bad: Vec<&String> = self.d.trace.iter().filter(|t| t.contains("changed outside")).collect();
        assert!(bad.is_empty(), "{bad:?}");
    }
    fn key(&mut self, k: Key) { self.ev(Event::Key(k)); }
    fn go(&mut self, to: To) { self.key(Key::Desk(to)); }
    fn open(&mut self, a: App) { self.d.ensure_open(a, &mut self.p); self.drawn(); }
    fn wait(&mut self, ms: u64) { self.now += ms; self.d.tick(self.now, &mut self.p); self.drawn(); }
    fn shown(&self) -> Vec<App> { self.d.wins.iter().filter(|w| !w.min).map(|w| w.app).collect() }
    fn click(&mut self, x: i32, y: i32) { self.ev(Event::Pointer { x, y }); self.ev(Event::Button(true)); self.ev(Event::Button(false)); }
    fn says(&self, what: &str) -> bool { self.d.a11y_tree().children.iter().any(|n| n.name == what) }
}

#[test]
fn each_has_its_own_windows() {
    let mut t = T::new();
    for a in [App::Notes, App::Files, App::Settings] { t.open(a); }
    t.key(Key::Place(aurora_gfx::desktop::Way::Down));
    assert_eq!(t.shown(), [App::Notes, App::Files], "Settings is minimised");
    let empty = { t.go(To::Next); t.wait(2_000); t.d.render().px.clone() };
    assert_eq!((t.d.desk(), t.shown(), t.d.focused()), (1, vec![], None));
    t.open(App::Terminal);
    assert_eq!(t.shown(), [App::Terminal]);
    t.go(To::Before);
    assert_eq!((t.d.desk(), t.shown()), (0, vec![App::Notes, App::Files]), "in their order, and what was minimised is");
    // No further than the first and the last, nor to one there is not.
    t.go(To::Before);
    assert_eq!(t.d.desk(), 0);
    t.go(To::Nr(3));
    t.go(To::Next);
    t.go(To::Nr(9));
    assert_eq!((t.d.desk(), t.shown()), (3, vec![]));
    t.wait(2_000);
    let other = t.d.render().px.clone();
    // The same empty desktop, but for the box on the bar and what the shelf says runs.
    let differs = |a: &[u32], b: &[u32]| a.iter().zip(b).enumerate().filter(|(i, (a, b))| a != b && (32..700).contains(&(i / 1280))).count();
    assert_eq!(differs(&empty, &other), 0);
    // Closed there, while another shows.
    t.d.close(App::Terminal);
    t.drawn();
    t.go(To::Nr(1));
    assert!(t.shown().is_empty());
}

#[test]
fn a_window_is_taken_along() {
    let mut t = T::new();
    for a in [App::Notes, App::Files] { t.open(a); }
    let at = |t: &T, a: App| { let w = t.d.wins.iter().find(|w| w.app == a).unwrap(); (w.desk, w.r.x as i32, w.r.y as i32) };
    let was = at(&t, App::Files);
    t.go(To::TakeNext);
    assert_eq!((t.d.desk(), t.shown(), at(&t, App::Files)), (1, vec![App::Files], (1, was.1, was.2)));
    t.open(App::Settings);
    t.go(To::TakeBefore);
    assert_eq!((t.d.desk(), t.shown()), (0, vec![App::Notes, App::Settings]));
    assert_eq!(t.d.focused(), Some(App::Settings), "it is in front there");
    // Without a window nothing is taken anywhere.
    t.go(To::Nr(2));
    t.go(To::TakeNext);
    assert_eq!(t.d.desk(), 2);
    // Alt+Tab goes through those that show.
    t.go(To::Nr(0));
    t.key(Key::CycleWindow(false));
    t.key(Key::CycleWindow(false));
    assert!(t.shown().len() == 2 && t.d.desk() == 0);
}

#[test]
fn what_is_asked_for_is_gone_to() {
    let mut t = T::new();
    t.open(App::Files);
    t.open(App::Settings);
    // Minimised on the first, then asked for from the second.
    t.key(Key::Place(aurora_gfx::desktop::Way::Down));
    t.go(To::Next);
    t.open(App::Notes);
    t.open(App::Settings);
    assert_eq!((t.d.desk(), t.shown()), (0, vec![App::Files, App::Settings]));
    // The Window menu has all of them, and says where they are.
    t.d.handle(Event::Key(Key::FocusMenus), &mut t.p);
    while t.d.menu.as_ref().is_some_and(|m| m.name != "Window") { t.key(Key::Right); }
    let m = t.d.menu.as_ref().unwrap();
    let there: Vec<(&str, &str)> = m.items.iter().filter(|i| ["Files", "Notes", "Settings"].contains(&i.text.as_str())).map(|i| (i.text.as_str(), i.keys.as_ref())).collect();
    assert_eq!(there, [("Files", ""), ("Notes", "Desktop 2"), ("Settings", "")]);
    let r = m.row(m.items.iter().position(|i| i.text == "Notes").unwrap());
    t.click(r.x as i32 + 20, r.y as i32 + 8);
    assert_eq!((t.d.desk(), t.d.focused()), (1, Some(App::Notes)));
}

#[test]
fn the_bar_shows_them_once_there_are_two() {
    let mut t = T::new();
    t.open(App::Files);
    let find = aurora_gfx::chrome::bar_find_pill(1280.0, false);
    let third = find.0 as i32 - 74 + 2 * 15 + 5;
    t.click(third, 15);
    assert_eq!(t.d.desk(), 0, "nothing is there yet");
    let px = |t: &mut T, x: i32| { t.ev(Event::Pointer { x: 640, y: 600 }); t.d.render().px[15 * 1280 + x as usize] };
    let bar = px(&mut t, third);
    t.go(To::Next);
    assert_ne!(px(&mut t, third), bar);
    t.click(third, 15);
    assert_eq!(t.d.desk(), 2);
    // Its name is said and shown, and goes.
    assert!(t.says("Desktop 3"));
    let mid = t.d.render().px[400 * 1280 + 640 - 90];
    t.wait(1_000);
    assert!(!t.says("Desktop 3"));
    assert_ne!(t.d.render().px[400 * 1280 + 640 - 90], mid);
    // Not while the button is down.
    t.go(To::Nr(0));
    let r: Rect = t.d.wins[0].r;
    t.ev(Event::Pointer { x: r.x as i32 + 300, y: r.y as i32 + 20 });
    t.ev(Event::Button(true));
    t.ev(Event::Pointer { x: r.x as i32 + 340, y: r.y as i32 + 40 });
    t.go(To::Next);
    assert_eq!(t.d.desk(), 0);
    t.ev(Event::Button(false));
}

#[test]
fn the_menu_key_after_minimising() {
    let mut t = T::new();
    t.open(App::Files);
    t.open(App::Settings);
    t.key(Key::Place(aurora_gfx::desktop::Way::Down));
    t.key(Key::ContextMenu);
    assert!(t.d.menu.is_some(), "it is for the window that is in front now");
}
