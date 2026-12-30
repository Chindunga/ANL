//! Dragging over the desktop: text out of a program's window and out of the Terminal, onto programs and the Terminal's line
//! (ABI 1.34), and files onto the Terminal.
use aurora_gfx::provider::Item;
use aurora_gfx::sysabi::{SURF_CLIP_MAX, SURF_EV_DROP, SURF_EV_DROP_TEXT, SURF_EV_POINTER, SURF_PTR_AWAY, SURF_PTR_COUNT, SURF_PTR_DOWN, SURF_PTR_MOVE, SURF_PTR_OVER, SURF_PTR_UP};
use aurora_gfx::theme::TITLE_H;
use aurora_gfx::{App, Desktop, Event, Key};
mod common;
use common::System;

const LEFT: f32 = 18.0;
const TOP: f32 = 46.0 + 20.0;
const ROW: f32 = 18.0;

struct T { d: Desktop, adv: f32 }
impl T {
    /// Two programs beside each other, and the Terminal under them.
    fn new() -> T {
        let mut d = common::desktop();
        while let Some(a) = d.focused() { d.close(a); }
        d.ensure_open(App::Terminal, &mut System);
        d.surface_new(7, 200, 120, "One").expect("a window");
        d.surface_new(8, 200, 120, "Two").expect("a window");
        let rows = d.wins.len();
        for (i, w) in d.wins.iter_mut().enumerate() {
            let (x, y) = match rows - i { 1 => (900.0, 60.0), 2 => (900.0, 300.0), _ => (40.0, 60.0) };
            (w.r.x, w.r.y) = (x, y);
        }
        d.set_theme(true);
        let adv = d.fonts.measure(aurora_gfx::Face::Mono, 12.5, "M", 0.0);
        let mut t = T { d, adv };
        t.show();
        t.d.set_verify(true);
        t.show();
        t.d.trace.clear();
        t.d.surface_events.clear();
        t
    }
    fn show(&mut self) {
        self.d.render();
        self.d.take_damage();
        let bad: Vec<&String> = self.d.trace.iter().filter(|t| t.contains("changed outside") || t.contains("differ from a full composition")).collect();
        assert!(bad.is_empty(), "{bad:?}");
    }
    fn ev(&mut self, e: Event) { self.d.handle(e, &mut System); self.show(); }
    fn at(&mut self, (x, y): (i32, i32)) { self.ev(Event::Pointer { x, y }); }
    /// A point in the content of a program, or in the text of the Terminal.
    fn place(&self, app: App, x: f32, y: f32) -> (i32, i32) { let r = self.d.wins.iter().find(|w| w.app == app).unwrap().r; ((r.x + x) as i32, (r.y + TITLE_H + y) as i32) }
    fn letter(&self, row: i32, col: usize) -> (i32, i32) { self.place(App::Terminal, LEFT + (col as f32 + 0.3) * self.adv, TOP - TITLE_H + row as f32 * ROW) }
    fn events(&mut self) -> Vec<(u32, u8, i32, i32)> { std::mem::take(&mut self.d.surface_events).into_iter().filter(|e| matches!(e.1, SURF_EV_POINTER | SURF_EV_DROP | SURF_EV_DROP_TEXT)).collect() }
    fn said(&self, what: &str) -> bool { self.d.trace.iter().any(|t| t == what) }
    /// Text goes out of the first program.
    fn pull(&mut self, text: &str) -> u32 {
        let from = self.place(App::Client(0), 30.0, 30.0);
        self.at(from);
        self.ev(Event::Button(true));
        let (a, _) = self.d.surface_drag(7, text.into());
        self.show();
        a.strip_prefix("ok ").unwrap_or_else(|| panic!("{a}")).parse().unwrap()
    }
}

const ONE: App = App::Client(0);
const TWO: App = App::Client(1);

#[test]
fn text_from_one_program_to_another() {
    let mut t = T::new();
    let n = t.pull("two words");
    t.events();
    // The rest of the press is the desktop's; the program under the pointer shows where the text would go.
    let (a, b, out) = (t.place(ONE, 60.0, 40.0), t.place(TWO, 50.0, 20.0), (700, 700));
    t.at(a);
    assert_eq!(t.events(), [(7, SURF_EV_POINTER, 60 | 40 << 16, SURF_PTR_OVER)]);
    t.at(b);
    assert_eq!(t.events(), [(7, SURF_EV_POINTER, 0, SURF_PTR_AWAY), (8, SURF_EV_POINTER, 50 | 20 << 16, SURF_PTR_OVER)]);
    t.at(out);
    assert_eq!(t.events(), [(8, SURF_EV_POINTER, 0, SURF_PTR_AWAY)]);
    t.at(b);
    t.events();
    t.ev(Event::Button(false));
    assert_eq!(t.events(), [(8, SURF_EV_DROP_TEXT, n as i32, 50 | 20 << 16)]);
    assert_eq!(t.d.focused(), Some(TWO));
    // Only that program takes it, as text, once.
    assert!(t.d.surface_drop(7, n, true).starts_with("err") && t.d.surface_drop(8, n, false).starts_with("err"));
    assert_eq!(t.d.surface_drop(8, n, true), "ok two words");
    assert!(t.d.surface_drop(8, n, true).starts_with("err"));
    assert!(t.said("drag: 9 character(s) from surface 7") && !t.d.trace.iter().any(|l| l.contains("words")), "{:?}", t.d.trace);
    // Back into its own window, with the number it was given.
    let n = t.pull("own");
    t.at(a);
    t.ev(Event::Button(false));
    assert!(t.events().contains(&(7, SURF_EV_DROP_TEXT, n as i32, 60 | 40 << 16)));
    // On a title bar, or beside everything, nothing gets it.
    for to in [t.place(TWO, 50.0, -20.0), out, (640, 5)] {
        t.pull("lost");
        t.at(to);
        t.ev(Event::Button(false));
        assert!(!t.events().iter().any(|e| e.1 == SURF_EV_DROP_TEXT), "{to:?}");
    }
    // The next press is one like any other.
    t.at(a);
    t.ev(Event::Button(true));
    t.at(b);
    assert!(t.events().iter().any(|e| e.0 == 7 && e.3 & 0xFF == SURF_PTR_MOVE));
    t.ev(Event::Button(false));
    assert!(t.events().iter().any(|e| e.0 == 7 && e.3 == SURF_PTR_UP));
}

/// The label goes along onto a second display, and across the edge of it.
#[test]
fn over_every_display() {
    use aurora_gfx::{compositor::Side, desktop::Out};
    for side in [Side::Right, Side::Left, Side::Above, Side::Below] {
        let mut t = T::new();
        t.d.set_outputs(&[Out { w: 640, h: 480, side, of: 0, id: 2, along: 0 }]).unwrap();
        t.d.set_verify(true);
        t.show();
        let edge = match side { Side::Right => (1200, 300), Side::Left => (-60, 300), Side::Above => (300, -30), Side::Below => (300, 780) };
        let there = match side { Side::Right => (1500, 300), Side::Left => (-400, 300), Side::Above => (300, -200), Side::Below => (300, 1000) };
        t.at(there);
        t.at((700, 700));
        t.pull("a text that is long enough");
        let at = |t: &T| t.d.back().px.clone();
        t.at(edge);
        t.at(there);
        let with = at(&t);
        t.at((there.0 + 40, there.1 + 20));
        assert!(with != at(&t), "{side:?}");
        t.ev(Event::Key(Key::Escape));
        t.ev(Event::Button(false));
        assert!(t.d.trace.iter().any(|l| l == "drag: given up"));
    }
}

#[test]
fn only_what_the_person_drags() {
    let mut t = T::new();
    let refused = |t: &mut T, id: u32, s: &str| { let r = t.d.surface_drag(id, s.into()).0; assert!(r.starts_with("err"), "{r}"); assert!(!t.d.trace.iter().any(|l| l.starts_with("drag:"))); };
    // Not without the button, not from a window that was not pressed, or on its title bar, nor for a window there is not.
    refused(&mut t, 7, "x");
    let (a, title) = (t.place(ONE, 30.0, 30.0), t.place(ONE, 60.0, -20.0));
    t.at(title);
    t.ev(Event::Button(true));
    refused(&mut t, 7, "x");
    t.ev(Event::Button(false));
    t.at(a);
    t.ev(Event::Button(true));
    refused(&mut t, 8, "x");
    refused(&mut t, 99, "x");
    refused(&mut t, 7, "");
    refused(&mut t, 7, &"x".repeat(SURF_CLIP_MAX + 1));
    assert!(t.d.surface_drag(7, "x".repeat(SURF_CLIP_MAX)).0.starts_with("ok "));
    t.show();
    t.d.trace.clear();
    refused(&mut t, 7, "again");
    // Escape gives it up, and no program hears of the key.
    let b = t.place(TWO, 50.0, 20.0);
    t.at(b);
    t.d.surface_events.clear();
    t.ev(Event::Key(Key::Escape));
    assert_eq!(std::mem::take(&mut t.d.surface_events), [(8, SURF_EV_POINTER, 0, SURF_PTR_AWAY)]);
    t.at(a);
    t.ev(Event::Button(false));
    assert!(!t.events().iter().any(|e| e.1 == SURF_EV_DROP_TEXT));
    // The window it comes from goes away meanwhile: the text is still the person's to drop. One it was dropped on takes it along.
    let n = t.pull("text");
    t.d.surface_gone(7);
    t.at(b);
    t.ev(Event::Button(false));
    assert!(t.events().contains(&(8, SURF_EV_DROP_TEXT, n as i32, 50 | 20 << 16)));
    t.d.surface_gone(8);
    t.d.surface_new(8, 200, 120, "New").expect("a window");
    assert!(t.d.surface_drop(8, n, true).starts_with("err"));
    // The lock screen ends a drag, and none begins behind it.
    let id = 8;
    t.d.render();
    let r = t.d.wins.last().unwrap().r;
    t.at(((r.x + 30.0) as i32, (r.y + TITLE_H + 30.0) as i32));
    t.ev(Event::Button(true));
    assert!(t.d.surface_drag(id, "secret".into()).0.starts_with("ok "));
    t.d.lock("test", &mut System);
    t.show();
    assert!(t.d.surface_drag(id, "secret".into()).0.starts_with("err"));
    t.ev(Event::Button(false));
    assert!(!t.events().iter().any(|e| e.1 == SURF_EV_DROP_TEXT));
}

#[test]
fn onto_the_line_of_the_terminal() {
    let mut t = T::new();
    t.d.term.set_input("say ".into());
    // The first line goes there, without what is no text, and nothing is run.
    t.pull("hello\u{1b}[2J there\nrm all");
    let to = t.letter(3, 5);
    t.at(to);
    assert!(t.events().iter().all(|e| e.0 == 7));
    t.ev(Event::Button(false));
    assert_eq!(t.d.term.input, "say hello[2J there");
    assert_eq!(t.d.focused(), Some(App::Terminal));
    assert!(t.said("drop: 14 character(s) on Terminal"), "{:?}", t.d.trace);
    // What is typed into a secret is dots.
    t.d.term.set_input("become admin ".into());
    t.pull("4711");
    t.at(to);
    t.ev(Event::Button(false));
    assert!(t.d.term.input.ends_with("4711") && !t.d.term.shown_input().contains("4711"));
}

#[test]
fn out_of_the_terminal() {
    let mut t = T::new();
    t.d.term.clear();
    t.d.term.push("alpha beta gamma".into());
    t.d.ensure_open(App::Terminal, &mut System);
    let select = |t: &mut T| { let (a, b) = (t.letter(0, 6), t.letter(0, 10)); t.d.input_ms += 5_000; t.at(a); t.ev(Event::Button(true)); t.at(b); t.ev(Event::Button(false)); };
    select(&mut t);
    assert_eq!(t.d.term.selected().as_deref(), Some("beta"));
    // A press on it and off again lets go of it; one beside it selects as ever.
    let (on, beside, two) = (t.letter(0, 7), t.letter(0, 2), t.place(TWO, 20.0, 20.0));
    t.d.input_ms += 5_000;
    t.at(on);
    t.ev(Event::Button(true));
    assert_eq!(t.d.term.selected().as_deref(), Some("beta"));
    t.ev(Event::Button(false));
    assert_eq!(t.d.term.selected(), None);
    // Dragged away it stays selected, and goes where it is let go.
    select(&mut t);
    t.d.input_ms += 5_000;
    t.at(on);
    t.ev(Event::Button(true));
    t.at(two);
    t.ev(Event::Button(false));
    let drop = t.events().into_iter().find(|e| e.1 == SURF_EV_DROP_TEXT).expect("a drop");
    assert_eq!((drop.0, drop.3), (8, 20 | 20 << 16));
    assert_eq!(t.d.surface_drop(8, drop.2 as u32, true), "ok beta");
    assert_eq!(t.d.term.selected().as_deref(), Some("beta"));
    assert!(t.said("drag: 4 character(s) from Terminal"));
    // Onto its own line too.
    t.d.ensure_open(App::Terminal, &mut System);
    t.d.input_ms += 5_000;
    t.at(on);
    t.ev(Event::Button(true));
    let low = t.letter(6, 3);
    t.at(low);
    t.ev(Event::Button(false));
    assert_eq!(t.d.term.input, "beta");
    // Beside it a press selects, also past the end of a line that is selected with the next one.
    t.d.term.push("delta".into());
    t.d.input_ms += 5_000;
    let (next, far) = (t.letter(1, 2), t.letter(0, 30));
    t.at(on);
    t.ev(Event::Key(Key::Escape));
    t.at(beside);
    t.ev(Event::Button(true));
    t.at(next);
    t.ev(Event::Button(false));
    assert_eq!(t.d.term.selected().as_deref(), Some("pha beta gamma\nde"));
    t.d.input_ms += 5_000;
    t.at(far);
    t.ev(Event::Button(true));
    t.at(on);
    t.ev(Event::Button(false));
    assert_eq!(t.d.term.selected().as_deref(), Some("eta gamma"));
    t.d.input_ms += 5_000;
    t.ev(Event::Key(Key::Escape));
    t.at(beside);
    t.ev(Event::Button(true));
    t.at(on);
    t.ev(Event::Button(false));
    assert_eq!(t.d.term.selected().as_deref(), Some("pha b"));
}

#[test]
fn files_onto_the_terminal() {
    let mut t = T::new();
    t.d.ensure_open(App::Files, &mut System);
    let i = t.d.wins.iter().position(|w| w.app == App::Files).unwrap();
    (t.d.wins[i].r.x, t.d.wins[i].r.y) = (500.0, 60.0);
    t.d.files.path = "/home/alice".into();
    let item = |n: &str| Item { name: n.into(), folder: false, public: false, size: 1, encrypted: false, system: false, changed: 0 };
    t.d.files.items = vec![item("a.txt"), item("my letter.txt")];
    t.d.set_theme(false);
    t.show();
    let r = t.d.wins[i].r;
    let spot = |t: &T, k: usize| {
        let g = aurora_gfx::apps::files_layout(&t.d.files, r.w, r.h, 0.0);
        let c = g.slots.iter().find(|s| s.item == k).unwrap();
        ((r.x + c.x + c.w * 0.5) as i32, (r.y + c.y + c.h * 0.5) as i32)
    };
    t.d.term.set_input("read".into());
    let (from, to) = (spot(&t, 1), t.letter(3, 5));
    t.at(from);
    t.ev(Event::Button(true));
    t.at(to);
    t.ev(Event::Button(false));
    assert_eq!(t.d.term.input, "read \"/home/alice/my letter.txt\" ");
    // Several at once, each by its path.
    t.d.term.set_input(String::new());
    t.d.files.choose(None);
    t.d.ensure_open(App::Files, &mut System);
    t.d.handle(Event::Key(Key::Ctrl('a')), &mut System);
    t.at(from);
    t.ev(Event::Button(true));
    t.at(to);
    t.ev(Event::Button(false));
    assert_eq!(t.d.term.input, "/home/alice/a.txt \"/home/alice/my letter.txt\" ");
}

/// A program hears how often in a row the button was pressed, by when that was, not by when it gets to it.
#[test]
fn presses_in_a_row_are_counted_for_programs() {
    let mut t = T::new();
    let mut press = |ms: u64, x: f32| {
        t.d.input_ms = ms;
        let at = t.place(TWO, x, 30.0);
        t.at(at);
        t.ev(Event::Button(true)); t.ev(Event::Button(false));
        let down: Vec<i32> = t.events().iter().filter(|e| e.3 & 0xFF == SURF_PTR_DOWN).map(|e| e.3).collect();
        assert!(down.len() == 1 && down[0] >> 8 & 0xFF == 1, "{down:?}");
        down[0] >> SURF_PTR_COUNT
    };
    assert_eq!([press(5_000, 50.0), press(5_400, 51.0), press(5_800, 50.0), press(6_000, 50.0)], [1, 2, 3, 1]);
    assert_eq!([press(9_000, 50.0), press(9_600, 50.0), press(9_700, 90.0)], [1, 1, 1], "too late, or elsewhere");
}
