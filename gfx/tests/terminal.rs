//! Selecting and copying in the Terminal: with the pointer, with the keyboard, and what is copied.
use aurora_gfx::a11y::UNLOGGED;
use aurora_gfx::{App, Desktop, Event, Key, Redraw};
mod common;
use common::System;

/// Left of the text, the first row's middle, a row's height and a character's width, as the Terminal draws them.
const LEFT: f32 = 18.0;
const TOP: f32 = 46.0 + 20.0;
const ROW: f32 = 18.0;

struct T { d: Desktop, adv: f32, ms: u64 }

impl T {
    /// A Terminal with these lines, and nothing else open.
    fn new(lines: &[&str]) -> T {
        let mut d = common::desktop();
        while let Some(a) = d.focused() { d.close(a); }
        d.ensure_open(App::Terminal, &mut System);
        d.term.clear();
        for l in lines { d.term.push(String::from(*l)); }
        let adv = d.fonts.measure(aurora_gfx::Face::Mono, 12.5, "M", 0.0);
        d.render();
        d.set_verify(true);
        d.trace.clear();
        T { d, adv, ms: 10_000 }
    }
    fn ev(&mut self, e: Event) -> Redraw {
        self.d.input_ms = self.ms;
        let r = self.d.handle(e, &mut System);
        if r != Redraw::None { self.d.render(); self.d.take_damage(); }
        let bad: Vec<&String> = self.d.trace.iter().filter(|t| t.contains("changed outside")).collect();
        assert!(bad.is_empty(), "{e:?}: {bad:?}");
        r
    }
    fn key(&mut self, k: Key) { self.ev(Event::Key(k)); }
    /// The pointer over the character `col` of the row `row` (`part` of the way into it).
    fn to(&mut self, row: i32, col: usize, part: f32) {
        let r = self.d.wins.last().unwrap().r;
        let (x, y) = (r.x + LEFT + (col as f32 + part) * self.adv, r.y + TOP + row as f32 * ROW);
        self.ev(Event::Pointer { x: x as i32, y: y as i32 });
    }
    fn press(&mut self, row: i32, col: usize) { self.to(row, col, 0.3); self.ev(Event::Button(true)); }
    fn drag(&mut self, from: (i32, usize), to: (i32, usize)) { self.ms += 5_000; self.press(from.0, from.1); self.to(to.0, to.1, 0.3); self.ev(Event::Button(false)); }
    fn click(&mut self, row: i32, col: usize) { self.ms += 100; self.press(row, col); self.ev(Event::Button(false)); }
    fn text(&self) -> String { self.d.term.selected().unwrap_or_default() }
}

/// A PIN on the command line is dots while it is typed, and stays so when the line is given up.
#[test]
fn a_pin_is_never_on_the_screen() {
    let mut t = T::new(&[]);
    let keys = |t: &mut T, s: &str| for c in s.chars() { t.key(Key::Char(c)); };
    keys(&mut t, "become admin 12");
    assert_eq!(t.d.term.shown_input(), "become admin \u{2022}\u{2022}");
    let two = t.d.back().px.clone();
    t.key(Key::Backspace);
    keys(&mut t, "7");
    assert!(t.d.back().px == two, "another digit looks the same");
    // An edit further ahead makes it something else, or not.
    t.key(Key::Home); keys(&mut t, "x");
    assert_eq!(t.d.term.shown_input(), "xbecome admin 17");
    t.key(Key::Backspace); t.key(Key::End); keys(&mut t, "3");
    t.key(Key::Ctrl('c'));
    assert!(t.d.term.lines.iter().any(|l| l.ends_with("become admin \u{2022}\u{2022}\u{2022}^C")) && !t.d.term.lines.iter().any(|l| l.contains('7')), "{:?}", t.d.term.lines);
    assert!(t.d.term.input.is_empty() && t.d.term.shown_input().is_empty());
    keys(&mut t, "look 12");
    assert_eq!(t.d.term.shown_input(), "look 12");
}

#[test]
fn dragging() {
    let mut t = T::new(&["hello world", "[ ok ] second", "", "last"]);
    t.drag((0, 6), (0, 9));
    assert_eq!(t.text(), "wor");
    assert!(t.d.trace.iter().any(|l| l == "term: 3 character(s) selected"));
    // Backwards, over lines, past the end of one, and past the end of all: the command line stays out.
    t.drag((1, 6), (0, 6));
    assert_eq!(t.text(), "world\n[ ok ]");
    t.drag((0, 40), (3, 2));
    assert_eq!(t.text(), "\n[ ok ] second\n\nla");
    // (On what is selected a press would drag it: `drag.rs`.)
    t.key(Key::Escape);
    t.drag((1, 7), (9, 3));
    assert_eq!(t.text(), "second\n\nlast");
    // A press alone takes nothing and lets go of what was selected.
    let before = { t.ms += 5_000; t.click(2, 0); t.d.back().px.clone() };
    assert!(t.text().is_empty() && t.d.term.sel.is_none());
    t.drag((0, 0), (0, 5));
    assert_ne!(t.d.back().px, before);
    t.key(Key::Escape);
    t.to(2, 0, 0.3);
    assert!(t.d.back().px == before && t.text().is_empty());
    assert!(!t.d.trace.iter().any(|l| l.contains("hello") || l.contains("second")), "never what was selected");
}

#[test]
fn words_and_lines() {
    let mut t = T::new(&["copied to /home/alice/a file.txt, 3 KiB", "next one"]);
    t.click(0, 14);
    t.click(0, 14);
    assert_eq!(t.text(), "/home/alice/a");
    t.click(0, 14);
    assert_eq!(t.text(), "copied to /home/alice/a file.txt, 3 KiB");
    // The fourth is a first one again, as is one that comes late or lands elsewhere.
    t.click(0, 14);
    assert!(t.text().is_empty());
    t.ms += 2_000;
    t.click(0, 25);
    t.ms += 2_000;
    t.click(0, 25);
    assert!(t.text().is_empty());
    t.click(0, 25);
    assert_eq!(t.text(), "file.txt");
    t.click(1, 1);
    assert!(t.text().is_empty());
    // Dragging on from a second press takes whole words, both ways.
    t.ms += 2_000;
    t.click(0, 25);
    t.ms += 100;
    t.press(0, 25);
    t.to(1, 1, 0.3);
    assert_eq!(t.text(), "file.txt, 3 KiB\nnext");
    t.to(0, 8, 0.3);
    assert_eq!(t.text(), "to /home/alice/a file.txt");
    t.ev(Event::Button(false));
}

#[test]
fn copying() {
    let mut t = T::new(&["one", "two  ", "three"]);
    // Nothing selected: nothing is copied, and no program is interrupted.
    t.key(Key::Copy);
    assert!(!t.d.trace.iter().any(|l| l.contains("clipboard") || l.contains("ctrl-c")));
    t.drag((0, 0), (1, 20));
    t.key(Key::Copy);
    assert!(t.d.trace.iter().any(|l| l == "clipboard: 7 character(s) from Terminal"), "{:?}", t.d.trace);
    assert_eq!(t.text(), "one\ntwo", "it stays selected");
    t.key(Key::Ctrl('v'));
    assert_eq!(t.d.term.input, "one");
    t.key(Key::Ctrl('c'));
    assert!(t.d.trace.iter().any(|l| l.starts_with("term: ctrl-c")));
    // More than the clipboard holds is refused and said, not cut.
    for _ in 0..200 { t.d.term.push("x".repeat(200)); }
    t.d.trace.clear();
    let first = t.d.term.gone;
    t.d.term.sel = Some(((first, 0), t.d.term.end()));
    t.key(Key::Copy);
    assert!(!t.d.trace.iter().any(|l| l.starts_with("clipboard:")));
    assert!(t.d.trace.iter().any(|l| l.contains("Not copied")), "{:?}", t.d.trace);
}

#[test]
fn with_the_keyboard() {
    let lines: Vec<String> = (0..100).map(|i| format!("line {i}")).collect();
    let mut t = T::new(&lines.iter().map(String::as_str).collect::<Vec<_>>());
    t.d.access.reader = true;
    t.key(Key::Shift(aurora_gfx::desktop::Way::Up));
    t.key(Key::Shift(aurora_gfx::desktop::Way::Up));
    assert_eq!(t.text(), "line 98\nline 99");
    // The line it came to is read, and stays out of the log.
    let said = t.d.trace.iter().rfind(|l| l.starts_with("reader: ")).unwrap().clone();
    let (logged, spoken) = said.split_once(UNLOGGED).unwrap();
    assert!(spoken.starts_with("line 98") && !logged.contains("98"), "{said:?}");
    t.key(Key::Shift(aurora_gfx::desktop::Way::Down));
    assert_eq!(t.text(), "line 99");
    // Going on beyond what shows scrolls.
    for _ in 0..60 { t.key(Key::Shift(aurora_gfx::desktop::Way::Up)); }
    assert!(t.text().starts_with("line 39\n") && t.d.term.scroll > 0);
    for _ in 0..60 { t.key(Key::Shift(aurora_gfx::desktop::Way::Down)); }
    assert_eq!((t.text().as_str(), t.d.term.scroll), ("line 99", 0));
    // Up alone is the history's.
    t.d.term.history = vec!["echo".into()];
    t.d.term.hist_pos = 1;
    t.key(Key::Up);
    assert_eq!((t.d.term.input.as_str(), t.text().as_str()), ("echo", "line 99"));
}

#[test]
fn lines_that_come_and_go() {
    let mut t = T::new(&["first", "second"]);
    t.drag((1, 0), (1, 6));
    // New lines leave the selection on its text, also when old ones go at the top.
    for i in 0..aurora_gfx::apps::SCROLLBACK - 1 { t.d.term.push(format!("{i}")); }
    assert_eq!(t.text(), "second");
    t.d.term.push("one more".into());
    assert_eq!(t.text(), "");
    t.d.render();
    t.key(Key::Ctrl('l'));
    assert!(t.d.term.sel.is_none() && t.d.term.lines.is_empty());
    // Long lines are wrapped on the screen and one line in the copy; dragging above the window scrolls to them.
    let long = "abcdefghij".repeat(30);
    t.d.term.push(long.clone());
    for i in 0..60 { t.d.term.push(format!("{i}")); }
    t.d.render();
    t.ms += 5_000;
    t.press(3, 0);
    for k in 0..70 { t.to(-4, 40 + k % 2, 0.3); }
    t.to(0, 0, 0.0);
    t.ev(Event::Button(false));
    assert!(t.text().starts_with(&format!("{long}\n0\n1\n")), "{}", &t.text()[..20]);
}
