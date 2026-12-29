//! The desktop in another language than English. (Tests of their own program: the language is the whole process's.)
mod common;
use aurora_gfx::intl;
use aurora_gfx::provider::{Act, Effect, Found, Item, Provider, Run};
use aurora_gfx::{Event, Key};

/// Held by a test that changes the language.
static LANGUAGE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Default)]
struct Sys;
impl Provider for Sys {
    fn user_name(&self) -> String { "alice".into() }
    fn is_admin(&self) -> bool { false }
    fn home(&self) -> String { "/home/alice".into() }
    fn prompt(&self) -> String { "$".into() }
    fn list(&mut self, _: &str) -> Result<Vec<Item>, String> { Ok(Vec::new()) }
    fn read_text(&mut self, _: &str) -> Result<String, String> { Err("none".into()) }
    fn is_dir(&mut self, _: &str) -> Option<bool> { None }
    fn search(&mut self, _: &str, _: usize) -> Vec<Found> { Vec::new() }
    fn run(&mut self, _: &str) -> Run { Run::default() }
    fn free_text(&mut self) -> String { String::new() }
    fn sphere_note(&mut self, _: &str) -> String { String::new() }
    fn about(&mut self) -> Vec<(String, String)> { Vec::new() }
    fn complete(&self, _: &str) -> Vec<String> { Vec::new() }
}

/// What the system tells comes in the language that was chosen; what a program or a person wrote stays as it is.
#[test]
fn notifications_in_the_chosen_language() {
    let _only = LANGUAGE.lock().unwrap_or_else(|e| e.into_inner());
    let (mut d, mut p) = (common::desktop(), Sys);
    d.tick(1_000, &mut p);
    let note = |t: &str, b: &str, acts| Effect::Notify(t.into(), b.into(), false, acts);
    let mut seen = Vec::new();
    for tag in ["en-GB", "de-DE", "fr-FR", "he-IL"] {
        d.access_command("locale", tag);
        d.shell_effects(vec![note("Printing waits", "letter on blue.txt: the printer is out of paper", vec![Act::Printers]), note("Printed", "canceled", Vec::new())], &mut p);
        d.render();
        let n = d.centre.notes.iter().take(2).map(|n| (n.title.clone(), n.body.clone(), n.labels().concat())).collect::<Vec<_>>();
        seen.push(n);
    }
    let of = |t: &str, b: &str, l: &str| (String::from(t), String::from(b), String::from(l));
    let waits = |i: usize| seen[i].iter().find(|n| n.1 != "canceled").cloned().unwrap();
    assert_eq!(waits(0), of("Printing waits", "letter on blue.txt: the printer is out of paper", "Printers"));
    assert_eq!(waits(1), of("Der Druck wartet", "letter on blue.txt: der Drucker hat kein Papier", "Drucker"));
    assert_eq!(waits(2), of("Impression en attente", "letter on blue.txt: l’imprimante n’a plus de papier", "Imprimantes"));
    // The name of a file is no word of ours.
    for (i, title) in ["Printed", "Gedruckt", "Imprimé", "הודפס"].iter().enumerate() { assert!(seen[i].contains(&of(title, "canceled", "")), "{:?}", seen[i]); }
    // What a program or the desktop tells by `notify` is shown as it was given.
    d.notify("Printed", "x", false);
    assert!(d.centre.notes.iter().any(|n| n.title == "Printed" && n.body == "x"));
    d.handle(Event::Key(Key::Notifications), &mut p);
    d.render();
    aurora_gfx::theme::set_locale(&intl::DEFAULT);
}

/// The pages of Settings: each name has room in its tab in every language, in the chosen page's heavier letters too, and the tabs
/// stand side by side within the window.
#[test]
fn names_of_the_settings_pages_fit_their_tabs() {
    use aurora_gfx::{sysui, text::Face, theme};
    let _only = LANGUAGE.lock().unwrap_or_else(|e| e.into_inner());
    let mut f = common::fonts();
    for tag in ["en-GB", "de-DE", "fr-FR", "ar-EG", "he-IL"] {
        theme::set_locale(&intl::find(tag).expect(tag));
        for w in [776.0, 1240.0] {
            let tabs: Vec<_> = (0..sysui::SETTINGS_PAGES.len()).map(|i| sysui::settings_tab(w, i)).collect();
            assert!(tabs[0].x >= 12.0 && tabs.last().map(|r| r.x + r.w).unwrap() <= w - 12.0, "{tag} at {w}");
            for (i, r) in tabs.iter().enumerate() {
                if i > 0 { assert!((r.x - tabs[i - 1].x - tabs[i - 1].w - 4.0).abs() < 0.01); }
                let name = f.measure(Face::Semibold, theme::T_BODY, theme::page_name(i), 0.0);
                // (It is written smaller when it does not fit: never by more than a twentieth.)
                assert!(r.w - 8.0 >= name * 0.95, "{tag} at {w}: {} is {name} wide in {}", theme::page_name(i), r.w);
            }
        }
    }
    theme::set_locale(&intl::DEFAULT);
}

/// Whatever the desktop passes through its dictionary is in it, in every language.
#[test]
fn the_desktop_s_own_words_are_known() {
    fn files(dir: &std::path::Path, to: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() { let p = e.unwrap().path(); if p.is_dir() { files(&p, to) } else if p.extension().is_some_and(|e| e == "rs") { to.push(p) } }
    }
    let mut all = Vec::new();
    files(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut all);
    let de = intl::find("de-DE").unwrap();
    let (mut n, mut lost) = (0, Vec::new());
    for p in all {
        let t = std::fs::read_to_string(&p).unwrap();
        for call in ["tr(\"", "tf(\""] {
            for (i, _) in t.match_indices(call) {
                if t[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_') { continue; }
                let rest = &t[i + call.len()..];
                let mut end = 0;
                while !rest[end..].starts_with('"') { end += if rest[end..].starts_with('\\') { 2 } else { rest[end..].chars().next().unwrap().len_utf8() }; }
                let word = rest[..end].replace("\\u{2026}", "…").replace("\\u{201c}", "“").replace("\\u{201d}", "”").replace("\\\"", "\"");
                n += 1;
                if intl::catalog::app(&de, &word).is_none() && intl::words::word(&de, &word).is_none() { lost.push(format!("{}: {word}", p.file_name().unwrap().to_string_lossy())); }
            }
        }
    }
    assert!(n > 300 && lost.is_empty(), "{n} words, not known: {lost:#?}");
}
