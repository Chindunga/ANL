#![allow(dead_code)]
//! A desktop with everything over its windows that there is, one after the other, from the left and from the right.
use aurora_gfx::a11y::{Node, Role};
use aurora_gfx::provider::{ElevateReq, Machine, PromptReq};
use aurora_gfx::task_manager::{Layout, View};
use aurora_gfx::text::Written;
use aurora_gfx::{chrome, sysui, App, Desktop, Event, Key};
use crate::common::fonts;
use crate::full::Full;

pub const W: f32 = 1280.0;
/// The language of all desktops here, if not English: the words of a process are those of one language at a time.
pub static LANGUAGE: std::sync::RwLock<Option<&str>> = std::sync::RwLock::new(None);

/// `words`: all that was written, for every time the screen was drawn.
pub struct One { pub d: Desktop, pub p: Full, pub words: Vec<Vec<Written>> }
impl One {
    pub fn new(right: bool, scene: Scene) -> One { One::looking(right, "light", None, scene) }
    /// `look`: `light`, `dark` or `contrast`. `scale`: how many percent of the pixels.
    pub fn looking(right: bool, look: &str, scale: Option<u32>, scene: Scene) -> One { One::with(right, look, scale, 100, scene) }
    /// `text`: how large the letters are, in percent.
    pub fn with(right: bool, look: &str, scale: Option<u32>, text: u32, scene: Scene) -> One {
        let mut p = Full::default();
        let s = scale.and_then(aurora_gfx::scale::Scale::from_percent).unwrap_or(aurora_gfx::scale::Scale::ONE);
        let mut d = Desktop::on_screen_of(s.px(W as usize), s.px(800), Some(s), fonts(), &mut p, Vec::new(), "08:30".into());
        d.fonts.written = Some(Vec::new());
        if look == "contrast" { d.access_command("contrast", "on"); } else { d.set_theme(look == "dark"); }
        if text != 100 { d.access_command("text", &text.to_string()); }
        if let Some(l) = *LANGUAGE.read().unwrap() { d.access_command("locale", l); } else { d.locale.rtl = right; }
        d.set_machine(Machine { volume: Some((30, false)), battery: Some((60, false)), ..Machine::default() });
        d.tick(1000, &mut p);
        let mut one = One { d, p, words: Vec::new() };
        one.draw();
        scene(&mut one);
        one.draw();
        one.d.trace.clear();
        one.p.asked.clear();
        one
    }
    pub fn draw(&mut self) {
        self.d.render();
        if let Some(w) = &mut self.d.fonts.written { let w = core::mem::take(w); if !w.is_empty() { self.words.push(w); } }
    }
    pub fn key(&mut self, k: Key) { self.d.handle(Event::Key(k), &mut self.p); self.draw(); }
    pub fn press(&mut self, x: f32, y: f32) {
        self.d.handle(Event::Pointer { x: x as i32, y: y as i32 }, &mut self.p);
        self.d.handle(Event::Button(true), &mut self.p);
        self.d.handle(Event::Button(false), &mut self.p);
        self.draw();
    }
    /// A press at a place given as for a desktop from the left.
    pub fn press_over(&mut self, x: f32, y: f32) { self.press(if self.d.locale.rtl { W - 1.0 - x.floor() } else { x.floor() }, y) }
    /// What was done, and what is there now.
    pub fn told(&mut self) -> (Vec<String>, Vec<String>, Vec<String>) {
        let mut there = Vec::new();
        for n in &self.d.a11y_tree().children { lines(n, 0, &mut there); }
        // (Places and sizes of frames are not what this is about.)
        let trace = self.d.trace.drain(..).filter(|l| !l.starts_with("frame") && !l.starts_with("damage")).collect();
        (trace, core::mem::take(&mut self.p.asked), there)
    }
    /// What lies over the windows, one by one.
    pub fn over(&self) -> Vec<Node> {
        let mut v = Vec::new();
        for n in self.d.a11y_tree().children.iter().filter(|n| n.role != Role::Window) { leaves(n, &mut v); }
        v
    }
}
pub type Scene = fn(&mut One);

pub fn leaves(n: &Node, out: &mut Vec<Node>) { if n.children.is_empty() { out.push(n.clone()) } else { for c in &n.children { leaves(c, out) } } }
pub fn lines(n: &Node, deep: usize, out: &mut Vec<String>) {
    out.push(format!("{}{:?} {} = {} [{}]", " ".repeat(deep), n.role, n.name, n.value, n.states));
    for c in &n.children { lines(c, deep + 1, out); }
}

pub const SCENES: [(&str, Scene); 14] = [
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

/// The middle of what has that name, in English.
pub fn at(o: &One, name: &'static str) -> (f32, f32) {
    let name = aurora_gfx::theme::tr(name);
    let v = o.over();
    let n = v.iter().find(|n| n.name == name).unwrap_or_else(|| panic!("no {name}: {v:#?}"));
    (n.bounds.x + n.bounds.w * 0.5, n.bounds.y + n.bounds.h * 0.5)
}
pub fn title(o: &One, n: usize) -> (f32, f32) {
    let v: Vec<Node> = o.over().into_iter().filter(|n| n.role == Role::MenuItem || n.role == Role::Menu).collect();
    let b = v[n - 1].bounds;
    (b.x + b.w * 0.5, b.y + b.h * 0.5)
}

/// Presses a control of a window.
pub fn control(o: &mut One, app: App, b: aurora_gfx::desktop::Rect) {
    let b = o.d.control_place(app, b).unwrap();
    o.press(b.x + b.w * 0.5, b.y + b.h * 0.5);
}

/// The windows of the system, page by page.
pub const WINDOWS: [(&str, Scene); 11] = [
    ("a list", |o| {
        let w = o.d.wins.iter().find(|w| w.app == App::Files).unwrap().r.w;
        control(o, App::Files, aurora_gfx::filelist::view_buttons(w).unwrap()[1]);
        assert!(o.d.files.view.how == aurora_gfx::filelist::How::List);
        o.key(Key::Down);
    }),
    ("everything as cards", |o| {
        let w = o.d.wins.iter().find(|w| w.app == App::Files).unwrap().r.w;
        for by in ["name", "changed", "kind"] { o.d.shell_effects(vec![aurora_gfx::provider::Effect::Look("files".into(), format!("{by} cards"))], &mut o.p); o.draw(); }
        control(o, App::Files, aurora_gfx::filelist::view_buttons(w).unwrap()[2]);
        o.key(Key::Down);
    }),
    ("settings", |o| {
        o.d.ensure_open(App::Settings, &mut o.p);
        let w = o.d.wins.iter().find(|w| w.app == App::Settings).unwrap().r.w;
        for k in 0..sysui::SETTINGS_PAGES.len() { control(o, App::Settings, sysui::settings_tab(w, k)); }
    }),
    ("settings, as small as it can be", |o| {
        o.d.ensure_open(App::Settings, &mut o.p);
        let w = o.d.wins.iter_mut().find(|w| w.app == App::Settings).unwrap();
        (w.r.w, w.r.h) = sysui::SETTINGS_LEAST;
        o.draw();
        for k in 0..sysui::SETTINGS_PAGES.len() { control(o, App::Settings, sysui::settings_tab(sysui::SETTINGS_LEAST.0, k)); }
    }),
    ("software", |o| { o.d.ensure_open(App::Software, &mut o.p); for k in 0..3 { control(o, App::Software, sysui::soft_tab(k)); } }),
    ("tasks", |o| {
        o.d.ensure_open(App::TaskManager, &mut o.p);
        let r = o.d.wins.iter().find(|w| w.app == App::TaskManager).unwrap().r;
        for v in View::ALL { control(o, App::TaskManager, Layout::new(r.w, r.h, v != View::Performance).tabs(v)); }
    }),
    ("notes", |o| { o.d.open_file("/home/alice/letter.txt", &mut o.p); }),
    ("a quick look", |o| {
        o.key(Key::Down); o.key(Key::Char(' '));
        assert!(o.d.trace.iter().any(|l| l.contains("a quick look at")), "{:?}", o.d.trace);
        // Everything in the folder, one after the other.
        for _ in 0..8 { o.key(Key::Right); }
    }),
    ("the keys", |o| { o.d.handle(Event::Key(Key::ToggleFind), &mut o.p); }),
    ("player", |o| { o.d.ensure_open(App::Player, &mut o.p); }),
    // Each of them has the keyboard once, and is behind another then.
    ("windows behind windows", |o| {
        o.d.open_file("/home/alice/letter.txt", &mut o.p);
        o.draw();
        for app in ALL_WINDOWS { o.d.ensure_open(app, &mut o.p); o.draw(); }
    }),
];
pub const ALL_WINDOWS: [App; 7] = [App::Settings, App::Software, App::TaskManager, App::Player, App::Terminal, App::Files, App::Notes];
