//! Every word on the desktop can be read, in each look: what is written stands out from what it is written on.
use aurora_gfx::surface::contrast;
use aurora_gfx::task_manager::{Layout, View};
use aurora_gfx::text::Written;
use aurora_gfx::{sysui, App, Event, Key};
mod common;
#[path = "common/full.rs"]
mod full;
#[path = "common/scenes.rs"]
mod scenes;
use scenes::*;

fn control(o: &mut One, app: App, b: aurora_gfx::desktop::Rect) {
    let b = o.d.control_place(app, b).unwrap();
    o.press(b.x + b.w * 0.5, b.y + b.h * 0.5);
}

/// The windows of the system, page by page.
const WINDOWS: [(&str, Scene); 8] = [
    ("a list", |o| {
        let w = o.d.wins.iter().find(|w| w.app == App::Files).unwrap().r.w;
        control(o, App::Files, aurora_gfx::filelist::view_buttons(w).unwrap()[1]);
        assert!(o.d.files.view.rows);
        o.key(Key::Down);
    }),
    ("settings", |o| {
        o.d.ensure_open(App::Settings, &mut o.p);
        let w = o.d.wins.iter().find(|w| w.app == App::Settings).unwrap().r.w;
        for k in 0..sysui::SETTINGS_PAGES.len() { control(o, App::Settings, sysui::settings_tab(w, k)); }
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
];

fn faint(look: &str, least: f32) -> Vec<String> {
    let mut found: Vec<(u32, String)> = Vec::new();
    for (right, scale) in [(false, None), (true, None), (false, Some(200))] {
        for (what, scene) in SCENES.into_iter().chain(WINDOWS) {
            let mut o = One::looking(right, look, scale, scene);
            let all: Vec<Written> = o.d.fonts.written.take().unwrap_or_default();
            assert!(all.len() > 20, "{what}: only {} words", all.len());
            for w in all {
                let c = contrast(w.ink, w.ground);
                // (Large letters need less.)
                if c < if w.size >= 18.0 { least / 1.5 } else { least } { found.push(((c * 100.0) as u32, format!("{:.2} {what}: {:?} {:#08x} on {:#08x}", c, w.text, w.ink, w.ground))); }
            }
        }
    }
    found.sort();
    found.dedup();
    found.into_iter().map(|f| f.1).collect()
}

#[test]
fn with_high_contrast() { let v = faint("contrast", 7.0); assert!(v.is_empty(), "{}", v.join("\n")); }
#[test]
fn in_the_dark() { let v = faint("dark", 4.5); assert!(v.is_empty(), "{}", v.join("\n")); }
#[test]
fn in_the_light() { let v = faint("light", 4.5); assert!(v.is_empty(), "{}", v.join("\n")); }
