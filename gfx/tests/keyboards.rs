//! The keyboard layouts a person has: the key and the signs that go to the next one, the list in Settings > Region, what is kept,
//! and Caps Lock.
mod common;
use aurora_gfx::a11y::{Node, Role, SELECTED};
use aurora_gfx::intl::layout::Chosen;
use aurora_gfx::provider::{Effect, Found, Item, Machine, Provider, Run};
use aurora_gfx::{keys::Stroke, region, sysui, App, Desktop, Event, Key};

/// The kernel's part: it has the layouts, and the shell's command sets them.
struct Sys { keys: Chosen, prefs: String, asked: Vec<String> }
impl Provider for Sys {
    fn user_name(&self) -> String { "alice".into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { "/home/alice".into() }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, _: &str) -> Result<Vec<Item>, String> { Ok(Vec::new()) }
    fn read_text(&mut self, p: &str) -> Result<String, String> { if p.ends_with("/.aura-prefs") { Ok(self.prefs.clone()) } else { Err("no".into()) } }
    fn is_dir(&mut self, _: &str) -> Option<bool> { None }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, line: &str) -> Run {
        let mut r = Run::default();
        if let Some(t) = line.strip_prefix("keyboard ") {
            self.asked.push(t.into());
            self.keys = Chosen::parse(t).unwrap();
            r.effects.push(Effect::Access("keyboard".into(), self.keys.text()));
        }
        r
    }
    fn next_keyboard(&mut self) { self.keys.turn(); }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
}

struct T { d: Desktop, p: Sys, now: u64 }
impl T {
    fn new(keys: &str) -> T {
        let mut t = T { d: common::desktop(), p: Sys { keys: Chosen::parse(keys).unwrap(), prefs: String::new(), asked: Vec::new() }, now: 1_000 };
        t.d.tick(t.now, &mut t.p);
        t.d.render();
        t.d.set_verify(true);
        t.told(false);
        t
    }
    /// What the kernel says after anything changed.
    fn told(&mut self, caps: bool) { self.d.set_machine(Machine { keys: self.p.keys, caps, ..Machine::default() }); self.draw(); }
    fn draw(&mut self) {
        self.d.render();
        self.d.take_damage();
        let bad: Vec<&String> = self.d.trace.iter().filter(|t| t.contains("changed outside")).collect();
        assert!(bad.is_empty(), "{bad:?}");
    }
    fn key(&mut self, k: Key) { self.d.handle(Event::Key(k), &mut self.p); self.draw(); }
    fn click(&mut self, r: (f32, f32)) {
        self.d.handle(Event::Pointer { x: r.0 as i32, y: r.1 as i32 }, &mut self.p);
        for down in [true, false] { self.d.handle(Event::Button(down), &mut self.p); }
        self.draw();
    }
    fn node(&self, role: Role) -> Option<Node> { find(&self.d.a11y_tree(), role, "Keyboard layout") }
    fn sign(&self) -> Option<(String, (f32, f32))> { self.node(Role::Button).map(|n| (n.value.to_string(), (n.bounds.x + n.bounds.w * 0.5, n.bounds.y + n.bounds.h * 0.5))) }
    fn note(&self) -> Option<String> { self.node(Role::Status).map(|n| n.value.to_string()) }
    fn next(&mut self) { self.key(Key::Stroke(Stroke::parse("Super+Shift+Space").unwrap())); }
}
fn find(n: &Node, role: Role, name: &str) -> Option<Node> {
    if n.role == role && n.name == name { return Some(n.clone()); }
    n.children.iter().find_map(|c| find(c, role, name))
}

#[test]
fn a_key_or_the_sign_goes_to_the_next() {
    let mut t = T::new("he,us");
    let (name, at) = t.sign().unwrap();
    assert_eq!((name.as_str(), t.note()), ("עברית", None));
    t.next();
    assert_eq!((t.p.keys.text().as_str(), t.d.typing().0, t.sign().unwrap().0.as_str(), t.note().as_deref()), ("us,he", t.p.keys, "English (US)", Some("English (US)")));
    t.now += 1500; t.d.tick(t.now, &mut t.p); t.draw();
    assert_eq!(t.note(), None);
    t.click(at);
    assert_eq!((t.p.keys.text().as_str(), t.note().as_deref()), ("he,us", Some("עברית")));
    // The note of the volume and this one do not lie on each other.
    t.d.set_machine(Machine { volume: Some((50, false)), keys: t.p.keys, ..Machine::default() });
    t.key(Key::Volume(1));
    assert_eq!(t.note(), None);
    // With one layout there is no sign, and the key only says which it is.
    let mut t = T::new("de");
    assert_eq!(t.sign(), None);
    t.next();
    assert_eq!((t.p.keys.text().as_str(), t.note().as_deref()), ("de", Some("Deutsch")));
}

#[test]
fn the_sign_in_screen_has_them_too() {
    let mut t = T::new("ru,us");
    t.d.lock("test", &mut t.p);
    t.draw();
    let (name, at) = t.sign().unwrap();
    assert_eq!(name, "Русский");
    assert!(at.0 > 1100.0, "{at:?}");
    t.click(at);
    assert_eq!(t.p.keys.text(), "us,ru");
    t.next();
    assert_eq!(t.p.keys.text(), "ru,us");
    let (note, sel) = (t.node(Role::Status).unwrap().bounds, find(&t.d.a11y_tree(), Role::ListItem, "alice"));
    assert!(sel.is_none_or(|n| n.bounds.y >= note.y + note.h || n.bounds.y + n.bounds.h <= note.y), "{note:?}");
    let said = |t: &T| find(&t.d.a11y_tree(), Role::Status, "Caps Lock is on.").is_some();
    assert!(!said(&t));
    t.told(true);
    assert!(said(&t) && t.d.typing().1);
    t.told(false);
    assert!(!said(&t));
}

#[test]
fn settings_has_a_list_of_them() {
    let mut t = T::new("us");
    t.d.ensure_open(App::Settings, &mut t.p);
    t.draw();
    let r = t.d.wins.last().unwrap().r;
    let at = |c: aurora_gfx::desktop::Rect| (r.x + c.x + c.w * 0.5, r.y + c.y + c.h * 0.5);
    t.click(at(sysui::settings_tab(r.w, region::PAGE)));
    let r = sysui::settings_page(r);
    let at = |c: aurora_gfx::desktop::Rect| (r.x + c.x + c.w * 0.5, r.y + c.y + c.h * 0.5);
    let zones = t.d.settings.region.shown.len();
    t.click(at(region::keyboard_rect(r.w)));
    assert!(t.d.settings.region.boards && t.d.settings.region.shown.len() > 20 && zones > 300);
    for (what, n) in [("hebr", 1), ("deut", 2), ("german", 2), ("xyz", 0)] {
        for c in what.chars() { t.key(Key::Char(c)); }
        assert_eq!(t.d.settings.region.shown.len(), n, "{what}");
        for _ in what.chars() { t.key(Key::Backspace); }
    }
    // Another one goes with those that are there, up to four; the one in use stays in use.
    for (id, has) in [("he", "us,he"), ("de", "us,he,de"), ("fr", "us,he,de,fr"), ("es", "us,he,de,fr"), ("he", "us,de,fr"), ("us", "de,fr"), ("fr", "de"), ("de", "de")] {
        for c in id.chars() { t.key(Key::Char(c)); }
        let i = t.d.settings.region.shown.iter().position(|l| l.1 == aurora_gfx::intl::layout::Layout::from_name(id).unwrap().id() as i32).unwrap();
        t.click(at(region::row_rect(r.w, i)));
        t.told(false);
        assert_eq!((t.p.keys.text().as_str(), t.d.settings.region.keys), (has, t.p.keys), "{id}");
        let list = find(&t.d.a11y_tree(), Role::List, "Keyboard layout").unwrap();
        assert_eq!(list.children[i].states & SELECTED != 0, t.p.keys.has(aurora_gfx::intl::layout::Layout::from_name(id).unwrap()));
        assert_eq!(t.d.settings.region.msg.is_empty(), !matches!((id, has), ("es", _) | ("de", "de")), "{id}");
        while !t.d.settings.region.query.is_empty() { t.key(Key::Backspace); }
    }
    t.key(Key::Escape);
    assert!(!t.d.settings.region.boards && t.d.settings.region.shown.len() == zones);
}

#[test]
fn they_are_kept_per_person() {
    let mut t = T::new("de");
    // (Written by hand, without the layout that goes with it.)
    t.p.prefs = "keyboard he\n".into();
    t.d.resume(&mut t.p, t.now, false);
    t.draw();
    assert_eq!((t.p.asked.last().map(String::as_str), t.d.typing().0.text().as_str()), (Some("he,us"), "he,us"));
    t.p.prefs = "keyboard xx\n".into();
    t.d.resume(&mut t.p, t.now, false);
    assert_eq!(t.d.typing().0.text(), "us");
}
