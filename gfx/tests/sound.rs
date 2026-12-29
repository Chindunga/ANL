//! How loud it is: by the keyboard's keys, the speaker on the bar and what a person kept; and that the bar shows the machine as
//! the kernel says it is.
mod common;
use aurora_gfx::a11y::{Node, Role};
use aurora_gfx::provider::{Effect, Found, Item, Machine, MediaCtl, Provider, Run};
use aurora_gfx::text::Face;
use aurora_gfx::volume::{self, mute_rect, slider_rect, text};
use aurora_gfx::{chrome, theme, App, Desktop, Event, Key};
use std::collections::BTreeMap;

/// Two people with what they keep, and the sound card.
#[derive(Default)]
struct Sys { who: &'static str, kept: BTreeMap<(&'static str, String), String>, writes: usize, card: Vec<(u8, bool)> }
impl Provider for Sys {
    fn user_name(&self) -> String { self.who.into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { format!("/home/{}", self.who) }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, _: &str) -> Result<Vec<Item>, String> { Ok(Vec::new()) }
    fn read_text(&mut self, p: &str) -> Result<String, String> {
        if !p.ends_with("/.aura-prefs") { return Err("no".into()); }
        Ok(self.kept.iter().filter(|(k, _)| k.0 == self.who).map(|(k, v)| format!("{} {v}\n", k.1)).collect())
    }
    fn is_dir(&mut self, _: &str) -> Option<bool> { None }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, _: &str) -> Run { Run::default() }
    fn keep(&mut self, key: &str, value: &str) -> Result<(), String> { self.writes += 1; self.kept.insert((self.who, key.into()), value.into()); Ok(()) }
    fn set_volume(&mut self, percent: u8, muted: bool) { self.card.push((percent, muted)); }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
}

const W: f32 = 1280.0;
struct T { d: Desktop, p: Sys, now: u64 }
impl T {
    fn new(volume: Option<(u8, bool)>) -> T {
        let mut t = T { d: common::desktop(), p: Sys { who: "alice", ..Sys::default() }, now: 1_000 };
        t.d.tick(t.now, &mut t.p);
        t.d.render();
        t.d.set_verify(true);
        t.d.set_machine(Machine { volume, ..Machine::default() });
        t.draw();
        t
    }
    fn draw(&mut self) {
        self.d.render();
        self.d.take_damage();
        let bad: Vec<&String> = self.d.trace.iter().filter(|t| t.contains("changed outside")).collect();
        assert!(bad.is_empty(), "{bad:?}");
    }
    fn ev(&mut self, e: Event) { self.d.handle(e, &mut self.p); self.draw(); }
    fn key(&mut self, k: Key) { self.ev(Event::Key(k)); }
    fn to(&mut self, x: f32, y: f32) { self.ev(Event::Pointer { x: x as i32, y: y as i32 }); }
    fn click(&mut self, x: f32, y: f32) { self.to(x, y); self.ev(Event::Button(true)); self.ev(Event::Button(false)); }
    fn speaker(&mut self) { let r = chrome::bar_speaker(W, false); self.click(r.0 + 12.0, 12.0); }
    fn pass(&mut self, ms: u64) { self.now += ms; self.d.tick(self.now, &mut self.p); self.draw(); }
    fn kept(&self) -> Option<&str> { self.p.kept.get(&(self.p.who, "volume".to_string())).map(|s| s.as_str()) }
    /// What the bar's speaker says.
    fn bar(&self) -> String { find(&self.d.a11y_tree(), Role::Button, "Volume").map(|n| n.value.to_string()).unwrap_or_default() }
    fn said(&self) -> Option<String> { find(&self.d.a11y_tree(), Role::Status, "Volume").map(|n| n.value.to_string()) }
    fn slider(&self) -> Option<String> { find(&self.d.a11y_tree(), Role::Slider, "Volume").map(|n| n.value.to_string()) }
    fn sign_in(&mut self, who: &'static str) { self.p.who = who; self.d.resume(&mut self.p, self.now, false); self.draw(); }
}
fn find(n: &Node, role: Role, name: &str) -> Option<Node> {
    if n.role == role && n.name == name { return Some(n.clone()); }
    n.children.iter().find_map(|c| find(c, role, name))
}

#[test]
fn the_keys_make_it_louder_quieter_and_silent() {
    let mut t = T::new(Some((60, false)));
    assert_eq!((t.bar().as_str(), t.said()), ("60%", None));
    t.key(Key::Volume(1));
    assert_eq!((t.bar().as_str(), t.said().as_deref()), ("65%", Some("65%")));
    // Held, it goes on; mute does not go off and on by itself.
    for _ in 0..3 { t.ev(Event::Held(Key::Volume(-1))); }
    t.key(Key::Volume(0));
    t.ev(Event::Held(Key::Volume(0)));
    assert_eq!((t.bar(), t.p.card.last()), (text(Some((50, true))), Some(&(50, true))));
    // Quieter stays silent, louder is heard.
    t.key(Key::Volume(-1));
    assert_eq!(t.p.card.last(), Some(&(45, true)));
    t.key(Key::Volume(1));
    assert_eq!(t.p.card.last(), Some(&(50, false)));
    for _ in 0..30 { t.key(Key::Volume(1)); }
    assert_eq!(t.p.card.last(), Some(&(100, false)));
    let asked = t.p.card.len();
    t.key(Key::Volume(1));
    assert_eq!(t.p.card.len(), asked, "it is as loud as it gets");
    // Written once, when it was let alone; and the note goes.
    assert_eq!(t.p.writes, 0);
    t.pass(999);
    assert_eq!((t.p.writes, t.said().is_some()), (0, true));
    let due = t.d.next_wake();
    t.pass(300);
    assert!(due <= t.now, "the desktop asks to be woken for it");
    assert_eq!((t.kept(), t.p.writes, t.said()), (Some("100"), 1, None));
    t.pass(60_000);
    assert_eq!(t.p.writes, 1);
}

#[test]
fn the_panel_under_the_speaker_has_a_slider_and_mute() {
    let mut t = T::new(Some((60, false)));
    t.speaker();
    assert_eq!(t.slider().as_deref(), Some("60%"));
    // The slider is dragged, also past its ends.
    let s = slider_rect(W);
    let at = |n: f32| s.x + 10.0 + (s.w - 20.0) * n;
    t.to(at(0.25), s.y + 14.0);
    t.ev(Event::Button(true));
    assert_eq!(t.p.card.last(), Some(&(25, false)));
    t.to(at(0.8), 700.0);
    assert_eq!(t.p.card.last(), Some(&(80, false)));
    t.to(5.0, 700.0);
    t.ev(Event::Button(false));
    assert_eq!(t.p.card.last(), Some(&(0, false)));
    t.to(at(0.5), s.y + 14.0);
    assert_eq!(t.p.card.last(), Some(&(0, false)), "let go of");
    // The wheel over the panel and over the speaker; up is louder.
    t.ev(Event::Wheel(-2));
    assert_eq!(t.p.card.last(), Some(&(10, false)));
    let m = mute_rect(W);
    t.click(m.x + 5.0, m.y + 5.0);
    assert_eq!((t.p.card.last(), t.slider().as_deref()), (Some(&(10, true)), Some("10%")));
    // By the keyboard: the button has it after the click, then the slider.
    t.key(Key::Char(' '));
    t.key(Key::Tab);
    for k in [Key::Right, Key::Up, Key::PageUp, Key::Left] { t.key(k); }
    assert_eq!(t.p.card.last(), Some(&(35, false)));
    t.key(Key::End);
    assert_eq!(t.p.card.last(), Some(&(100, false)));
    // A volume key shows here, not in a note as well.
    t.key(Key::Volume(-1));
    assert_eq!((t.slider().as_deref(), t.said()), (Some("95%"), None));
    t.key(Key::Escape);
    assert_eq!(t.slider(), None);
    // A click beside it closes it too, and one on the speaker.
    t.speaker(); t.click(300.0, 600.0);
    assert_eq!(t.slider(), None);
    t.speaker(); t.speaker();
    assert_eq!(t.slider(), None);
    t.ev(Event::Wheel(1));
    assert_eq!(t.p.card.last(), Some(&(90, false)));
}

#[test]
fn each_person_has_their_own() {
    let mut t = T::new(Some((60, false)));
    t.key(Key::Volume(-1));
    // Locking keeps it at once.
    t.d.lock("away", &mut t.p);
    t.draw();
    assert_eq!(t.kept(), Some("55"));
    // Another person starts with what the system starts with.
    t.sign_in("bob");
    assert_eq!((t.p.card.last(), t.kept()), (Some(&(100, false)), None));
    t.key(Key::Volume(0));
    t.pass(2_000);
    assert_eq!(t.kept(), Some("100 muted"));
    t.d.lock("away", &mut t.p);
    t.sign_in("alice");
    assert_eq!(t.p.card.last(), Some(&(55, false)));
    // What is chosen on the sign-in screen is for whoever signs in: silent in a library stays silent.
    t.d.lock("away", &mut t.p);
    t.draw();
    t.key(Key::Volume(0));
    assert_eq!((t.p.card.last(), t.said().as_deref()), (Some(&(55, true)), Some("Muted")));
    t.pass(5_000);
    assert_eq!((t.kept(), t.said()), (Some("55"), None));
    t.sign_in("bob");
    t.pass(10);
    assert_eq!((t.p.card.last(), t.kept()), (Some(&(55, true)), Some("55 muted")));
}

/// Somebody signs in who never chose a volume, and whose desktop is made just then: it is not the one of the person before.
/// Whether two things on the screen cover each other.
fn meet(a: &Node, b: &Node) -> bool {
    let (a, b) = (&a.bounds, &b.bounds);
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

#[test]
fn on_the_sign_in_screen_the_note_covers_nobody() {
    let mut t = T::new(Some((60, false)));
    t.d.lock("test", &mut t.p);
    t.key(Key::Volume(1));
    let tree = t.d.a11y_tree();
    let note = find(&tree, Role::Status, "Volume").expect("the note shows there too");
    fn all<'a>(n: &'a Node, to: &mut Vec<&'a Node>) { to.push(n); for c in &n.children { all(c, to); } }
    let mut nodes = Vec::new();
    all(&tree, &mut nodes);
    let mut seen = 0;
    for n in nodes.into_iter().filter(|n| matches!(n.role, Role::Button | Role::TextField | Role::ListItem)) {
        seen += 1;
        assert!(!meet(&note, n), "it covers {:?} {}", n.role, n.name);
    }
    assert!(seen >= 4, "{seen}");
}

#[test]
fn what_a_notification_said_is_not_read_behind_the_sign_in_screen() {
    let mut t = T::new(None);
    t.d.notify("Mail", "from somebody", false);
    t.draw();
    t.d.lock("test", &mut t.p);
    assert!(t.d.toast.is_none());
    // A warning is for whoever is there, as it is if it comes later.
    t.d.locked = None;
    t.d.notify("Disk", "failing", true);
    t.d.lock("test", &mut t.p);
    assert!(t.d.toast.is_some());
}

#[test]
fn nobody_gets_what_another_person_chose() {
    let mut t = T::new(Some((60, true)));
    t.sign_in(t.p.who);
    assert_eq!((t.p.card.last(), t.bar().as_str(), t.kept()), (Some(&(100, false)), "100%", None));
    // But what was chosen on the sign-in screen just before is for them.
    let mut t = T::new(Some((60, false)));
    t.d.carry((0, 0), 1, (false, true));
    t.sign_in(t.p.who);
    t.pass(2_000);
    assert_eq!((t.p.card.len(), t.bar().as_str(), t.kept()), (0, "60%", Some("60")));
}

/// The shell's `volume` has set the card and kept it: the desktop only shows it.
#[test]
fn the_shell_and_the_kernel_say_how_it_is() {
    let mut t = T::new(Some((60, false)));
    t.d.shell_effects(vec![Effect::Look("volume".into(), "20 muted".into())], &mut t.p);
    t.draw();
    assert_eq!((t.bar().as_str(), t.p.writes), ("Muted", 0));
    t.d.set_machine(Machine { volume: Some((30, false)), battery: Some((80, true)), ..Machine::default() });
    t.draw();
    assert_eq!(t.bar(), "30%");
    let b = |t: &T| find(&t.d.a11y_tree(), Role::Status, "Battery").map(|n| n.value.to_string());
    assert_eq!(b(&t).as_deref(), Some("80%, charging"));
    // The speaker moved to the left of the battery.
    let r = chrome::bar_speaker(W, true);
    t.click(r.0 + 12.0, 12.0);
    assert_eq!(t.slider().as_deref(), Some("30%"));
    t.d.set_machine(Machine { volume: Some((30, false)), ..Machine::default() });
    t.draw();
    assert_eq!(b(&t), None);
}

#[test]
fn a_machine_without_a_volume_says_so() {
    let mut t = T::new(None);
    assert_eq!(t.bar(), "No volume control");
    t.key(Key::Volume(1));
    assert_eq!((t.said().as_deref(), t.p.card.len()), (Some("No volume control"), 0));
    t.speaker();
    for k in [Key::Up, Key::Char('m'), Key::Volume(0)] { t.key(k); }
    let s = slider_rect(W);
    t.click(s.x + 40.0, s.y + 12.0);
    t.ev(Event::Wheel(-1));
    assert_eq!((t.p.card.len(), t.slider()), (0, None));
    t.pass(5_000);
    assert_eq!(t.p.writes, 0);
}

/// The play key works from anywhere, if something is there to play.
#[test]
fn the_play_key_reaches_the_player_from_any_window() {
    let mut t = T::new(Some((60, false)));
    t.key(Key::Play);
    assert!(t.d.media_requests.is_empty());
    t.d.ensure_open(App::Player, &mut t.p);
    t.d.ensure_open(App::Terminal, &mut t.p);
    t.key(Key::Play);
    assert_eq!(t.d.media_requests, [MediaCtl::Toggle]);
    // It is not typed, and neither are the others.
    t.key(Key::Volume(1));
    assert_eq!(t.d.focused(), Some(App::Terminal));
}

/// In another language, and where the language is read from the right.
#[test]
fn the_words_are_in_the_catalogue() {
    for tag in ["de-DE", "fr-FR", "ar-EG", "he-IL"] {
        let l = aurora_gfx::intl::find(tag).expect(tag);
        for w in ["Volume", "Muted", "Mute", "Battery", "No volume control", "Louder", "Quieter", "Sound off or on", "Play or pause", "charging"] {
            assert!(aurora_gfx::intl::menus::menu(&l, w).or_else(|| aurora_gfx::intl::catalog::app(&l, w)).is_some(), "{tag}: {w}");
        }
    }
    // The longest of them fits into the note and the panel in every language.
    let mut f = common::fonts();
    let english = "No volume control";
    for l in &aurora_gfx::intl::LOCALES {
        let t = aurora_gfx::intl::menus::menu(l, english).unwrap_or(english);
        let (note, panel) = (f.measure(Face::Semibold, 13.0, t, 0.0), f.measure(Face::Regular, theme::T_BODY, t, 0.0));
        assert!(note <= volume::note_rect(W, 800.0, false).w - 12.0 && panel <= volume::panel_rect(W).w - 56.0 - 12.0, "{}: {note} and {panel}", l.tag);
    }
}
