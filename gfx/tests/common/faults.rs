//! Words that are over each other or cut off, wherever the desktop writes any.
use crate::scenes::*;
use aurora_gfx::text::Written;

/// So much of two words may be in the same place, in parts of the smaller one's height: the foot of a `g` above a capital letter.
const NEAR: f32 = 0.2;

fn over(a: &Written, b: &Written) -> bool {
    let (w, h) = (a.at.2.min(b.at.2) - a.at.0.max(b.at.0), a.at.3.min(b.at.3) - a.at.1.max(b.at.1));
    a.on == b.on && w > 1.0 && h > NEAR * (a.at.3 - a.at.1).min(b.at.3 - b.at.1)
}

/// What is wrong with letters `text` percent as large: in English from the left and from the right, or in the [`LANGUAGE`].
pub fn faults(text: u32) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for right in if LANGUAGE.read().unwrap().is_some() { &[false][..] } else { &[false, true] }.iter().copied() {
        for (what, scene) in SCENES.into_iter().chain(WINDOWS) {
            let one = One::with(right, "light", None, text, scene);
            let right = one.d.locale.rtl;
            for words in one.words {
                for (i, a) in words.iter().enumerate() {
                    if !right && a.at.2 > a.room + 1.0 && a.room > a.at.0 { found.push(format!("{what}, {text} %: {:?} is cut off, {:.0} of {:.0}", a.text, a.room - a.at.0, a.at.2 - a.at.0)); }
                    for b in &words[i + 1..] {
                        // (The same once more: it was drawn twice.)
                        if a.text != b.text && over(a, b) { found.push(format!("{what}, {text} %: {:?} and {:?} are over each other, {:?} {:?}", a.text, b.text, a.at, b.at)); }
                    }
                }
            }
        }
    }
    found.sort();
    found.dedup();
    found
}
