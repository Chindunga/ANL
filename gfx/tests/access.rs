//! What a program says is in its window, in the desktop's accessibility tree and in what the screen reader says: named and
//! placed, and what is the person's own content kept out of the log.
use aurora_gfx::a11y::{encode, Node, Role, CHECKED, FOCUSED, OWN_NAME, SELECTED, UNLOGGED};
use aurora_gfx::desktop::Rect;
use aurora_gfx::{App, Desktop, Event, Key};
mod common;
use common::{desktop, System};

#[test]
fn the_reader_says_what_is_in_a_programs_window() {
    let p = &mut System;
    let mut d = desktop();
    d.surface_new(7, 300, 200, "Letters").expect("a window");
    let at = Rect::new(20.0, 30.0, 100.0, 24.0);
    let window = |keep: u8, letter: u8| encode(&[
        Node::new(Role::CheckBox, "Keep", at).states(CHECKED | keep),
        Node::new(Role::List, "Letters", at).child(Node::new(Role::ListItem, "Dear Ada", at).states(SELECTED | OWN_NAME | letter).pos(1, 3)),
    ]);
    assert_eq!(d.surface_access(9, &window(0, 0)).0, "err 2 no such surface");
    assert!(d.surface_access(7, "0 desktop 1 0 0 9 9 0 0\tMine\t").0.starts_with("err "), "a program is not the desktop");
    // With the reader off nothing is said, but the tree has it, where the window is.
    d.trace.clear();
    assert_eq!(d.surface_access(7, &window(FOCUSED, 0)).0, "ok");
    assert!(d.trace.is_empty(), "{:?}", d.trace);
    let t = d.a11y_tree();
    let win = t.find(Role::Window, "Letters").expect("its window").bounds;
    let keep = t.find(Role::CheckBox, "Keep").expect("its check box");
    assert!(keep.bounds.x == win.x + 20.0 && keep.bounds.y > win.y + 30.0 && keep.bounds.w == 100.0);
    assert_eq!((t.count_focused(), t.focused().map(|n| n.name.as_str())), (1, Some("Keep")));
    // The reader follows what the program says next. The letter's name is said, and what is logged stops before it.
    d.access.reader = true;
    d.surface_access(7, &window(FOCUSED, 0));
    d.surface_access(7, &window(FOCUSED, 0));
    d.surface_access(7, &window(0, FOCUSED));
    assert_eq!(d.trace, [format!("reader: window{UNLOGGED}Letters, window"), "reader: Keep, check box, checked".to_string(), format!("reader: list item, selected, 2 of 3{UNLOGGED}Dear Ada, list item, selected, 2 of 3")]);
    assert!(!d.a11y_tree().lines().concat().contains("Dear Ada"));
    // Behind another window it has no focus, whatever the program says.
    d.handle(Event::Key(Key::TaskManager), p);
    assert!(d.focused() == Some(App::TaskManager));
    d.trace.clear();
    d.surface_access(7, &window(FOCUSED, 0));
    assert!(d.trace.is_empty(), "{:?}", d.trace);
    assert_eq!(d.a11y_tree().count_focused(), 1);
}

/// Ctrl with a letter, a digit or a sign is the program's (digits and signs since ABI 1.37); nothing else comes that way.
#[test]
fn ctrl_in_a_program() {
    use aurora_gfx::sysabi::{SURF_EV_SPECIAL, SURF_KEY_CTRL};
    let mut d = desktop();
    d.surface_new(8, 320, 200, "Pad").expect("a window");
    for (k, c) in [('v', 'v'), ('1', '1'), ('=', '='), ('~', '~')] {
        d.surface_events.clear();
        d.handle(Event::Key(Key::Ctrl(k)), &mut System);
        assert_eq!(d.surface_events, [(8, SURF_EV_SPECIAL, SURF_KEY_CTRL | c as i32, 0)]);
    }
    d.surface_events.clear();
    for k in ['\u{E9}', ' ', '\u{1}'] { d.handle(Event::Key(Key::Ctrl(k)), &mut System); }
    assert!(d.surface_events.is_empty());
}

/// A held key goes to a program as far as it types or moves: a button in it is pressed once.
#[test]
fn held_keys_in_a_program() {
    let mut d = desktop();
    d.surface_new(8, 320, 200, "Pad").expect("a window");
    let keys = |d: &mut Desktop, k: Key| { d.surface_events.clear(); d.handle(Event::Held(k), &mut System); d.surface_events.len() };
    // It says nothing about its window: everything goes to it.
    assert_eq!((keys(&mut d, Key::Enter), keys(&mut d, Key::Char('a')), keys(&mut d, Key::Down)), (1, 1, 1));
    for (role, typed) in [(Role::TextField, 1), (Role::Button, 0), (Role::CheckBox, 0), (Role::Choice, 0)] {
        d.surface_access(8, &encode(&[Node::new(role, "One", Rect::new(10.0, 10.0, 100.0, 20.0)).states(FOCUSED)]));
        assert_eq!((keys(&mut d, Key::Enter), keys(&mut d, Key::Char(' ')), keys(&mut d, Key::Ctrl('z')), keys(&mut d, Key::Down)), (typed, typed, typed, 1), "{role:?}");
    }
}
