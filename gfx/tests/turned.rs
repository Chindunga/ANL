//! A desktop that runs from the right does what the other does: everything over the windows stands at the mirrored place,
//! says the same and answers a press there, a wheel, and the arrow keys the other way round.
use aurora_gfx::a11y::{Node, Role};
use aurora_gfx::provider::{ElevateReq, Machine, PromptReq};
use aurora_gfx::{chrome, centre, Desktop, Event, Key};
mod common;
use common::fonts;
#[path = "common/full.rs"]
mod full;
use full::Full;

const W: f32 = 1280.0;

struct One { d: Desktop, p: Full }
impl One {
    fn new(right: bool, scene: Scene) -> One {
        let mut p = Full::default();
        let mut d = Desktop::new(W as usize, 800, fonts(), &mut p, Vec::new(), "08:30".into());
        d.locale.rtl = right;
        d.set_machine(Machine { volume: Some((30, false)), battery: Some((60, false)), ..Machine::default() });
        d.tick(1000, &mut p);
        d.render();
        let mut one = One { d, p };
        scene(&mut one);
        one.d.render();
        one.d.trace.clear();
        one.p.asked.clear();
        one
    }
    fn key(&mut self, k: Key) { self.d.handle(Event::Key(k), &mut self.p); self.d.render(); }
    fn press(&mut self, x: f32, y: f32) {
        self.d.handle(Event::Pointer { x: x as i32, y: y as i32 }, &mut self.p);
        self.d.handle(Event::Button(true), &mut self.p);
        self.d.handle(Event::Button(false), &mut self.p);
        self.d.render();
    }
    /// A press at a place given as for a desktop from the left.
    fn press_over(&mut self, x: f32, y: f32) { self.press(if self.d.locale.rtl { W - 1.0 - x.floor() } else { x.floor() }, y) }
    /// What was done, and what is there now.
    fn told(&mut self) -> (Vec<String>, Vec<String>, Vec<String>) {
        let mut there = Vec::new();
        for n in &self.d.a11y_tree().children { lines(n, 0, &mut there); }
        // (Places and sizes of frames are not what this is about.)
        let trace = self.d.trace.drain(..).filter(|l| !l.starts_with("frame") && !l.starts_with("damage")).collect();
        (trace, core::mem::take(&mut self.p.asked), there)
    }
    /// What lies over the windows, one by one.
    fn over(&self) -> Vec<Node> {
        let mut v = Vec::new();
        for n in self.d.a11y_tree().children.iter().filter(|n| n.role != Role::Window) { leaves(n, &mut v); }
        v
    }
}
type Scene = fn(&mut One);

fn leaves(n: &Node, out: &mut Vec<Node>) { if n.children.is_empty() { out.push(n.clone()) } else { for c in &n.children { leaves(c, out) } } }
fn lines(n: &Node, deep: usize, out: &mut Vec<String>) {
    out.push(format!("{}{:?} {} = {} [{}]", " ".repeat(deep), n.role, n.name, n.value, n.states));
    for c in &n.children { lines(c, deep + 1, out); }
}

const SCENES: [(&str, Scene); 14] = [
    ("the desktop", |_| ()),
    ("shelf by keyboard", |o| o.key(Key::FocusShelf)),
    ("find", |o| { o.key(Key::ToggleFind); for c in "set".chars() { o.key(Key::Char(c)); } }),
    ("notifications", |o| { o.d.notify("A disk", "is full", true); o.d.notify("Backup", "is done", false); o.key(Key::Notifications); }),
    ("a notification", |o| { o.d.notify("A disk", "is full", true); o.d.tick(1100, &mut o.p); o.d.tick(3000, &mut o.p); }),
    ("the file menu", |o| { let t = title(o, 1); o.press(t.0, t.1); }),
    ("the go menu", |o| { let t = title(o, 4); o.press(t.0, t.1); }),
    ("a question", |o| { o.p.question = Some(PromptReq { app: "paint".into(), perm: 1, what: "/home/alice/x".into() }); o.d.tick(7000, &mut o.p); }),
    ("rights", |o| { o.p.rights = Some(ElevateReq { program: "tool".into(), pid: 9, user: "alice".into(), reason: "to help".into() }); o.d.tick(7000, &mut o.p); }),
    ("wi-fi", |o| { let b = chrome::bar_signal(W, true); o.press_over(b.0 + 5.0, 14.0); }),
    ("volume", |o| { let at = at(o, "Volume"); o.press(at.0, at.1); }),
    ("signing in", |o| { o.d.lock("test", &mut o.p); }),
    ("printing", |o| { o.d.open_file("/home/alice/letter.txt", &mut o.p); o.key(Key::Ctrl('p')); }),
    ("windows in turn", |o| { o.key(Key::CycleWindow(false)); }),
];

/// The middle of what has that name.
fn at(o: &One, name: &str) -> (f32, f32) {
    let v = o.over();
    let n = v.iter().find(|n| n.name == name).unwrap_or_else(|| panic!("no {name}: {v:#?}"));
    (n.bounds.x + n.bounds.w * 0.5, n.bounds.y + n.bounds.h * 0.5)
}
fn title(o: &One, n: usize) -> (f32, f32) {
    let v: Vec<Node> = o.over().into_iter().filter(|n| n.role == Role::MenuItem || n.role == Role::Menu).collect();
    let b = v[n - 1].bounds;
    (b.x + b.w * 0.5, b.y + b.h * 0.5)
}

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
