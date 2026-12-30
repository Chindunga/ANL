//! With letters of every size no two words are written over each other, and none is cut off by what it is on.
use aurora_gfx::text::Written;
mod common;
#[path = "common/full.rs"]
mod full;
#[path = "common/scenes.rs"]
mod scenes;
use scenes::*;

/// So much of two words may be in the same place, in parts of the smaller one's height: the foot of a `g` above a capital letter.
const NEAR: f32 = 0.2;

fn over(a: &Written, b: &Written) -> bool {
    let (w, h) = (a.at.2.min(b.at.2) - a.at.0.max(b.at.0), a.at.3.min(b.at.3) - a.at.1.max(b.at.1));
    a.on == b.on && w > 1.0 && h > NEAR * (a.at.3 - a.at.1).min(b.at.3 - b.at.1)
}

fn faults(text: u32) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for right in [false, true] {
        for (what, scene) in SCENES.into_iter().chain(WINDOWS) {
            for words in One::with(right, "light", None, text, scene).words {
                for (i, a) in words.iter().enumerate() {
                    if !right && a.at.2 > a.room + 1.0 && a.room > a.at.0 { found.push(format!("{what}: {:?} is cut off, {:.0} of {:.0}", a.text, a.room - a.at.0, a.at.2 - a.at.0)); }
                    for b in &words[i + 1..] {
                        // (The same once more: it was drawn twice.)
                        if a.text != b.text && over(a, b) { found.push(format!("{what}: {:?} and {:?} are over each other, {:?} {:?}", a.text, b.text, a.at, b.at)); }
                    }
                }
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

#[test]
fn as_they_are_made() { let v = faults(100); assert!(v.is_empty(), "{}", v.join("\n")); }
#[test]
fn at_115() { let v = faults(115); assert!(v.is_empty(), "{}", v.join("\n")); }
#[test]
fn at_130() { let v = faults(130); assert!(v.is_empty(), "{}", v.join("\n")); }
#[test]
fn at_150() { let v = faults(150); assert!(v.is_empty(), "{}", v.join("\n")); }
#[test]
fn at_200() { let v = faults(200); assert!(v.is_empty(), "{}", v.join("\n")); }

/// What a question is about and who asks, with the longest and widest names there can be, shows to its end with letters of every
/// size: a program cannot push it off the card.
#[test]
fn a_question_shows_all_that_is_asked() {
    use aurora_gfx::provider::PromptReq;
    for text in [100, 115, 130, 150, 200] {
        for right in [false, true] {
            let o = One::with(right, "light", None, text, |o| {
                let path = aurora_gfx::text::plain(&format!("/home/alice/{}/the very last one.txt", "WWWW MMMM ".repeat(30)), 72);
                o.p.question = Some(PromptReq { app: "W".repeat(32), perm: 1, what: format!("{path} asked by {}, which it started", "M".repeat(32)) });
                o.d.tick(7000, &mut o.p);
            });
            let words: Vec<&Written> = o.words.last().unwrap().iter().filter(|w| w.size == 18.0).collect();
            let all: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
            assert!(all.concat().replace(' ', "").contains("lastone.txtaskedbyMMMM") && all.last().unwrap().ends_with("started?"), "{text}%: {all:#?}");
            let buttons = o.words.last().unwrap().iter().find(|w| w.text == "Don't allow").unwrap().at.1;
            assert!(words.iter().all(|w| w.at.3 < buttons - 4.0), "{text}%: over the buttons at {buttons}: {:?}", words.last());
        }
    }
}
