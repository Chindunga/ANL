//! Words are longer in other languages than in English. There, too, none are written over each other or cut off, whatever their size.
mod common;
#[path = "common/full.rs"]
mod full;
#[path = "common/scenes.rs"]
mod scenes;
#[path = "common/faults.rs"]
mod faults;

/// (One test for all of them: the language is that of the whole process.)
#[test]
fn in_every_language() {
    let mut found = Vec::new();
    for l in ["de-DE", "fr-FR", "ar-EG", "he-IL"] {
        *scenes::LANGUAGE.write().unwrap() = Some(l);
        let sizes = [100, 130, 150, 200].map(|text| std::thread::spawn(move || faults::faults(text)));
        for s in sizes { found.extend(s.join().unwrap().into_iter().map(|f| format!("{l}: {f}"))); }
    }
    assert!(found.is_empty(), "{} places\n{}", found.len(), found.join("\n"));
}
