//! What a program says is in its window, in the desktop's accessibility tree and in what the screen reader says: named and
//! placed, and what is the person's own content kept out of the log.
use aurora_gfx::a11y::{encode, Node, Role, CHECKED, FOCUSED, OWN_NAME, SELECTED, UNLOGGED};
use aurora_gfx::desktop::Rect;
use aurora_gfx::provider::{Found, Item, Provider, Run};
use aurora_gfx::{App, Desktop, Event, Fonts, Key};

struct System;
impl Provider for System {
    fn user_name(&self) -> String { "alice".into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { "/home/alice".into() }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, _: &str) -> Result<Vec<Item>, String> { Ok(Vec::new()) }
    fn read_text(&mut self, _: &str) -> Result<String, String> { Err("no".into()) }
    fn is_dir(&mut self, _: &str) -> Option<bool> { None }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, _: &str) -> Run { Run::default() }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
}

#[test]
fn the_reader_says_what_is_in_a_programs_window() {
    let fonts = Fonts::new(include_bytes!("../../assets/fonts/Inter-Regular-sub.ttf"), include_bytes!("../../assets/fonts/Inter-SemiBold-sub.ttf"),
        include_bytes!("../../assets/fonts/JetBrainsMono-Regular-sub.ttf"));
    let p = &mut System;
    let mut d = Desktop::new(1280, 800, fonts, p, Vec::new(), "08:30".into());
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
    assert_eq!(d.trace, ["reader: Keep, check box, checked".to_string(), format!("reader: list item, selected, 2 of 3{UNLOGGED}Dear Ada, list item, selected, 2 of 3")]);
    assert!(!d.a11y_tree().lines().concat().contains("Dear Ada"));
    // Behind another window it has no focus, whatever the program says.
    d.handle(Event::Key(Key::TaskManager), p);
    assert!(d.focused() == Some(App::TaskManager));
    d.trace.clear();
    d.surface_access(7, &window(FOCUSED, 0));
    assert!(d.trace.is_empty(), "{:?}", d.trace);
    assert_eq!(d.a11y_tree().count_focused(), 1);
}
